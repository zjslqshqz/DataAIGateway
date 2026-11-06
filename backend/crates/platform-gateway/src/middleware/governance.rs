//! Tool-call governance: rate limiting + auditing on the single dispatch path.
//!
//! Both entry points — the admin API (`POST /api/v1/mcp/tools/{name}/call`) and
//! the MCP transports (stdio / Streamable HTTP) — funnel through
//! [`McpRouter::dispatch`](crate::router::McpRouter::dispatch). Enforcing here
//! therefore keeps one source of truth and covers every transport, instead of
//! duplicating the checks at each surface.

use std::sync::Arc;
use std::time::Duration;

use platform_core::{
    daily_quota_allows, HotReloadConfig, PlatformError, PolicyStore, QuotaSink, TenantContext,
};
use serde_json::Value;
use tracing::warn;

use crate::error::GatewayError;
use crate::middleware::audit::{status, AuditRecord, AuditSink};
use crate::middleware::rate_limit::{tool_scope, RateLimiter};

/// Rate limiting and auditing for tool calls.
pub struct ToolGovernor {
    limiter: RateLimiter,
    audit: Arc<dyn AuditSink>,
    hot: HotReloadConfig,
    policies: PolicyStore,
    /// Daily-quota counters. `None` (e.g. in unit tests and the CLI surfaces)
    /// leaves the per-tool daily budget unenforced.
    quota: Option<Arc<dyn QuotaSink>>,
}

impl ToolGovernor {
    /// Build a governor that reads `rate_limit.*` and `audit.enabled` live from
    /// `hot`, resolves per-tool ceilings through `policies`, and persists records
    /// through `audit`.
    ///
    /// Daily quotas stay unenforced until a [`QuotaSink`] is attached with
    /// [`ToolGovernor::with_quota`], so existing callers are unaffected.
    pub fn new(hot: HotReloadConfig, audit: Arc<dyn AuditSink>, policies: PolicyStore) -> Self {
        Self {
            limiter: RateLimiter::new(hot.clone()),
            audit,
            hot,
            policies,
            quota: None,
        }
    }

    /// Enable the per-tool daily quota by attaching its counter sink.
    pub fn with_quota(mut self, quota: Arc<dyn QuotaSink>) -> Self {
        self.quota = Some(quota);
        self
    }

    /// The per-tool policy store, shared with whatever applies the other halves
    /// of a policy (limits and confirmation).
    pub fn policies(&self) -> &PolicyStore {
        &self.policies
    }

    /// Enforce the global limit, the per-data-source limit, and — when a policy
    /// sets one — the per-tool ceiling.
    pub fn check(
        &self,
        ctx: &TenantContext,
        datasource_id: Option<&str>,
        tool: Option<&str>,
    ) -> Result<(), GatewayError> {
        self.limiter.check(datasource_id)?;
        if let (Some(datasource_id), Some(tool)) = (datasource_id, tool) {
            let policy = self.policies.resolve(&ctx.tenant_id, datasource_id, tool);
            let (key, label) = tool_scope(datasource_id, tool);
            self.limiter.check_scoped(&key, &label, policy.qps)?;
        }
        Ok(())
    }

    /// Enforce the per-tool daily quota, when one is configured and a counter
    /// sink is attached (interfaces v2 §10.2).
    ///
    /// Reads the UTC day's count and refuses once the budget is spent. No-op
    /// when the tool has no `daily_quota` or no [`QuotaSink`] is attached, so
    /// the fast path never touches storage for unconfigured tools. Counting is
    /// **not** done here — every admitted call goes through
    /// [`Self::record_usage`], so `/usage` reflects traffic even without a quota
    /// (interfaces §24.2).
    pub async fn check_daily_quota(
        &self,
        ctx: &TenantContext,
        datasource_id: &str,
        tool: &str,
    ) -> Result<(), GatewayError> {
        let Some(quota) = &self.quota else {
            return Ok(());
        };
        let limit = match self
            .policies
            .resolve(&ctx.tenant_id, datasource_id, tool)
            .daily_quota
        {
            Some(limit) if limit > 0 => limit,
            _ => return Ok(()),
        };
        let day = chrono::Utc::now().date_naive();
        let used = quota.used(&ctx.tenant_id, datasource_id, tool, day).await?;
        if !daily_quota_allows(Some(limit), used) {
            let (_, label) = tool_scope(datasource_id, tool);
            let reset_at = chrono::Utc::now()
                .date_naive()
                .succ_opt()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|naive| naive.and_utc().to_rfc3339())
                .unwrap_or_else(|| "1970-01-01T00:00:00Z".into());
            return Err(GatewayError::QuotaExceeded {
                message: format!("daily quota exceeded for {label}: {used}/{limit} on {day}"),
                quota_remaining: 0,
                reset_at,
            });
        }
        Ok(())
    }

    /// Count one admitted call in `tool_usage_daily` (§24.2).
    ///
    /// Unlike [`Self::check_daily_quota`], this does **not** depend on a
    /// per-tool policy: every call that passed governance is counted, otherwise
    /// `/usage` would stay empty for tools without a daily quota.
    pub async fn record_usage(
        &self,
        ctx: &TenantContext,
        datasource_id: &str,
        tool: &str,
    ) -> Result<(), GatewayError> {
        let Some(quota) = &self.quota else {
            return Ok(());
        };
        let day = chrono::Utc::now().date_naive();
        quota.bump(&ctx.tenant_id, datasource_id, tool, day).await?;
        Ok(())
    }

    /// Append one audit record for a finished (or rejected) call.
    ///
    /// Auditing is best-effort: a sink failure is logged, never propagated, so a
    /// storage hiccup cannot turn a successful tool call into an error. When
    /// `audit.enabled` is false in the live config nothing is written.
    #[allow(clippy::too_many_arguments)]
    pub async fn record(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        datasource_id: Option<&str>,
        params: &Value,
        elapsed: Duration,
        outcome: &Result<Value, GatewayError>,
    ) {
        if !self.hot.current().audit.enabled {
            return;
        }

        let mut record = AuditRecord::new(
            ctx.tenant_id.clone(),
            ctx.user_id.clone(),
            tool_name.to_string(),
        )
        .with_params(params.clone());
        if let Some(id) = datasource_id {
            record = record.with_datasource(id);
        }

        // §20.6: a privileged call is audited **per statement**, so a partial
        // multi-statement run leaves one row per executed statement.
        if let Ok(value) = outcome {
            if let Some(statements) = value.get("statements").and_then(Value::as_array) {
                // §20.6 #5: the handle goes into the audit params even for the
                // BEGIN call, where only the response (not the request) has it.
                let transaction_id = value
                    .get("transaction")
                    .and_then(|tx| tx.get("id"))
                    .and_then(Value::as_str);
                for (index, statement) in statements.iter().enumerate() {
                    let mut params = params.clone();
                    if let Value::Object(map) = &mut params {
                        map.insert("statement_index".into(), serde_json::json!(index));
                        if let Some(id) = transaction_id {
                            map.insert("transaction_id".into(), serde_json::json!(id));
                        }
                        if let Some(sql) = statement.get("sql") {
                            map.insert("sql".into(), truncate_sql(sql));
                        }
                        if let Some(kind) = statement.get("kind") {
                            map.insert("kind".into(), kind.clone());
                        }
                        if let Some(affected) = statement.get("rows_affected") {
                            map.insert("rows_affected".into(), affected.clone());
                        }
                    }
                    let failed = statement.get("error").is_some_and(|e| !e.is_null());
                    let statement_rows = statement.get("rows_affected").and_then(Value::as_i64);
                    let mut one = AuditRecord::new(
                        ctx.tenant_id.clone(),
                        ctx.user_id.clone(),
                        tool_name.to_string(),
                    )
                    .with_params(params);
                    if let Some(id) = datasource_id {
                        one = one.with_datasource(id);
                    }
                    one = one.with_outcome(
                        elapsed.as_millis() as i64,
                        statement_rows,
                        if failed { status::ERROR } else { status::OK },
                    );
                    if let Some(reason) = statement.get("error").and_then(Value::as_str) {
                        one = one.with_error_reason(reason);
                    }
                    if let Err(e) = self.audit.record(one).await {
                        warn!(tool = tool_name, error = %e, "could not write audit record");
                    }
                }
                return;
            }
        }

        let status = match outcome {
            Ok(_) => status::OK,
            Err(e) if is_rejection(e) => status::REJECTED,
            Err(_) => status::ERROR,
        };
        let rows = outcome.as_ref().ok().and_then(rows_of);
        let mut record = record.with_outcome(elapsed.as_millis() as i64, rows, status);
        // §19.4 #2: only failed/rejected calls carry a reason; ok rows stay NULL.
        if let Err(error) = &outcome {
            record = record.with_error_reason(error.to_string());
        }

        if let Err(e) = self.audit.record(record).await {
            warn!(tool = tool_name, error = %e, "could not write audit record");
        }
    }
}

/// A call the platform refused, as opposed to one that failed inside a backend.
fn is_rejection(err: &GatewayError) -> bool {
    matches!(
        err,
        GatewayError::RateLimited { .. }
            | GatewayError::QuotaExceeded { .. }
            | GatewayError::Forbidden
            | GatewayError::Unauthorized
            | GatewayError::Platform(PlatformError::SqlRejected(_))
            | GatewayError::Platform(PlatformError::SqlParseError(_))
            | GatewayError::Platform(PlatformError::QuotaExceeded(_))
    )
}

/// Statements are stored verbatim up to 4096 characters (§20.6 #1).
fn truncate_sql(sql: &Value) -> Value {
    match sql.as_str() {
        Some(text) if text.chars().count() > 4096 => {
            let kept: String = text.chars().take(4096).collect();
            Value::String(format!("{kept}…"))
        }
        _ => sql.clone(),
    }
}

/// Row count for the audit trail: a bare array result, or an object carrying
/// `rows` (query result) / `row_count` (truncated result).
fn rows_of(value: &Value) -> Option<i64> {
    match value {
        Value::Array(items) => Some(items.len() as i64),
        Value::Object(map) => map
            .get("rows")
            .and_then(Value::as_array)
            .map(|rows| rows.len() as i64)
            .or_else(|| map.get("row_count").and_then(Value::as_i64)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use platform_core::{AppConfig, QuotaSink, Role};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingSink {
        records: Mutex<Vec<AuditRecord>>,
    }

    #[async_trait::async_trait]
    impl AuditSink for RecordingSink {
        async fn record(&self, record: AuditRecord) -> Result<(), PlatformError> {
            self.records.lock().unwrap().push(record);
            Ok(())
        }
    }

    fn config(audit_enabled: bool) -> AppConfig {
        AppConfig::from_yaml(&format!(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
audit:
  enabled: {audit_enabled}
"#
        ))
        .unwrap()
    }

    fn governor(enabled: bool) -> (ToolGovernor, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        (
            ToolGovernor::new(
                HotReloadConfig::new(config(enabled)),
                sink.clone() as Arc<dyn AuditSink>,
                PolicyStore::new(),
            ),
            sink,
        )
    }

    fn ctx() -> TenantContext {
        let mut ctx = TenantContext::new("t1", Role::Viewer);
        ctx.user_id = Some("u1".into());
        ctx
    }

    #[tokio::test]
    async fn records_successful_call_with_rows_and_datasource() {
        let (gov, sink) = governor(true);
        let params = serde_json::json!({ "schema": "public" });
        let outcome = Ok(serde_json::json!({ "rows": [[1], [2], [3]] }));

        gov.record(
            &ctx(),
            "prod-pg_list_tables",
            Some("prod-pg"),
            &params,
            Duration::from_millis(12),
            &outcome,
        )
        .await;

        let records = sink.records.lock().unwrap();
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        assert_eq!(rec.tenant_id, "t1");
        assert_eq!(rec.user_id.as_deref(), Some("u1"));
        assert_eq!(rec.tool_name, "prod-pg_list_tables");
        assert_eq!(rec.datasource_id.as_deref(), Some("prod-pg"));
        assert_eq!(rec.result_rows, Some(3));
        assert_eq!(rec.duration_ms, 12);
        assert_eq!(rec.status, status::OK);
    }

    #[tokio::test]
    async fn counts_a_bare_array_result() {
        let (gov, sink) = governor(true);
        let outcome = Ok(serde_json::json!(["public", "analytics"]));
        gov.record(
            &ctx(),
            "prod-pg_list_schemas",
            Some("prod-pg"),
            &serde_json::json!({}),
            Duration::from_millis(1),
            &outcome,
        )
        .await;
        assert_eq!(sink.records.lock().unwrap()[0].result_rows, Some(2));
    }

    #[tokio::test]
    async fn marks_guard_rejection_as_rejected() {
        let (gov, sink) = governor(true);
        let outcome: Result<Value, GatewayError> = Err(GatewayError::Platform(
            PlatformError::SqlRejected("DROP".into()),
        ));
        gov.record(
            &ctx(),
            "prod-pg_execute_query",
            Some("prod-pg"),
            &serde_json::json!({ "sql": "DROP TABLE t" }),
            Duration::from_millis(2),
            &outcome,
        )
        .await;

        let records = sink.records.lock().unwrap();
        assert_eq!(records[0].status, status::REJECTED);
        assert_eq!(records[0].result_rows, None);
        assert!(
            records[0]
                .error_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("DROP")),
            "rejection reason: {:?}",
            records[0].error_reason
        );
    }

    #[tokio::test]
    async fn marks_rate_limit_as_rejected_and_backend_errors_as_error() {
        let (gov, sink) = governor(true);
        let limited: Result<Value, GatewayError> = Err(GatewayError::RateLimited {
            target: "prod-pg".into(),
            retry_after_secs: 1,
        });
        gov.record(
            &ctx(),
            "prod-pg_list_tables",
            Some("prod-pg"),
            &serde_json::json!({}),
            Duration::from_millis(0),
            &limited,
        )
        .await;

        let boom: Result<Value, GatewayError> = Err(GatewayError::Platform(
            PlatformError::Internal("boom".into()),
        ));
        gov.record(
            &ctx(),
            "prod-pg_list_tables",
            Some("prod-pg"),
            &serde_json::json!({}),
            Duration::from_millis(0),
            &boom,
        )
        .await;

        let records = sink.records.lock().unwrap();
        assert_eq!(records[0].status, status::REJECTED);
        assert_eq!(records[1].status, status::ERROR);
        // §19.4 #2: failed calls carry a reason; it must reach the record.
        assert!(
            records[0]
                .error_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("rate limit exceeded")),
            "rate-limit reason: {:?}",
            records[0].error_reason
        );
        assert_eq!(records[1].error_reason.as_deref(), Some("boom"));
    }

    #[tokio::test]
    async fn disabled_audit_writes_nothing() {
        let (gov, sink) = governor(false);
        let outcome = Ok(serde_json::json!({ "rows": [] }));
        gov.record(
            &ctx(),
            "prod-pg_list_tables",
            Some("prod-pg"),
            &serde_json::json!({}),
            Duration::from_millis(1),
            &outcome,
        )
        .await;
        assert!(sink.records.lock().unwrap().is_empty());
    }

    #[test]
    fn per_tool_ceiling_comes_from_the_policy() {
        let mut table = platform_core::PolicyTable::new();
        table.insert(
            "t1",
            "prod-pg",
            "execute_query",
            platform_core::ToolPolicy {
                qps: Some(1),
                ..platform_core::ToolPolicy::default()
            },
        );
        let policies = PolicyStore::new();
        policies.replace(table);
        let gov = ToolGovernor::new(
            HotReloadConfig::new(config(true)),
            Arc::new(RecordingSink::default()) as Arc<dyn AuditSink>,
            policies,
        );
        let ctx = ctx();

        assert!(gov
            .check(&ctx, Some("prod-pg"), Some("execute_query"))
            .is_ok());
        assert!(matches!(
            gov.check(&ctx, Some("prod-pg"), Some("execute_query")),
            Err(GatewayError::RateLimited { .. })
        ));
        // A neighbouring tool on the same data source has its own bucket.
        assert!(gov
            .check(&ctx, Some("prod-pg"), Some("list_tables"))
            .is_ok());
        // And so does the same tool on another data source.
        assert!(gov
            .check(&ctx, Some("mysql"), Some("execute_query"))
            .is_ok());
    }

    #[test]
    fn a_policy_without_qps_adds_no_scoped_ceiling() {
        // Per-data-source limiting off, so only the generous global bucket and
        // the (absent) policy ceiling are in play.
        let cfg = AppConfig::from_yaml(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
rate_limit:
  global_qps: 1000
  per_datasource_qps: 0
"#,
        )
        .unwrap();
        let gov = ToolGovernor::new(
            HotReloadConfig::new(cfg),
            Arc::new(RecordingSink::default()) as Arc<dyn AuditSink>,
            PolicyStore::new(),
        );
        let ctx = ctx();
        for _ in 0..25 {
            assert!(gov
                .check(&ctx, Some("prod-pg"), Some("execute_query"))
                .is_ok());
        }
    }

    #[tokio::test]
    async fn daily_quota_is_unenforced_without_a_quota_store() {
        // A governor built without `with_quota` must never touch the database,
        // so the daily check is a no-op even when a policy sets a budget.
        let (gov, _) = governor(true);
        assert!(gov
            .check_daily_quota(&ctx(), "prod-pg", "execute_query")
            .await
            .is_ok());
    }

    #[derive(Default)]
    struct CountingQuotaSink {
        bumps: AtomicU64,
    }

    #[async_trait::async_trait]
    impl QuotaSink for CountingQuotaSink {
        async fn used(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, PlatformError> {
            Ok(0)
        }

        async fn bump(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, PlatformError> {
            Ok(self.bumps.fetch_add(1, Ordering::SeqCst) + 1)
        }
    }

    struct ExhaustedQuotaSink;

    #[async_trait::async_trait]
    impl QuotaSink for ExhaustedQuotaSink {
        async fn used(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, PlatformError> {
            Ok(1)
        }

        async fn bump(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, PlatformError> {
            Ok(1)
        }
    }

    #[tokio::test]
    async fn daily_quota_rejection_carries_reset_time() {
        let mut table = platform_core::PolicyTable::new();
        table.insert(
            "t1",
            "prod-pg",
            "execute_query",
            platform_core::ToolPolicy {
                daily_quota: Some(1),
                ..Default::default()
            },
        );
        let policies = PolicyStore::new();
        policies.replace(table);
        let gov = ToolGovernor::new(
            HotReloadConfig::new(config(true)),
            Arc::new(RecordingSink::default()) as Arc<dyn AuditSink>,
            policies,
        )
        .with_quota(Arc::new(ExhaustedQuotaSink));

        match gov
            .check_daily_quota(&ctx(), "prod-pg", "execute_query")
            .await
        {
            Err(GatewayError::QuotaExceeded {
                quota_remaining,
                reset_at,
                ..
            }) => {
                assert_eq!(quota_remaining, 0);
                assert!(reset_at.contains("T00:00:00"), "{reset_at}");
            }
            other => panic!("expected quota exceeded, got {other:?}"),
        }
    }

    /// §24.2: 计数与配额解耦——没有 daily_quota 的工具，准入后也要计数。
    /// 反向：把路由里的 `record_usage` 去掉，下面的断言会停在 0。
    #[tokio::test]
    async fn record_usage_counts_calls_without_a_daily_quota() {
        let sink = Arc::new(CountingQuotaSink::default());
        let (gov, _) = governor(true);
        let gov = gov.with_quota(sink.clone());

        gov.check_daily_quota(&ctx(), "prod-pg", "list_tables")
            .await
            .unwrap();
        assert_eq!(sink.bumps.load(Ordering::SeqCst), 0, "check 不应计数");

        gov.record_usage(&ctx(), "prod-pg", "list_tables")
            .await
            .unwrap();
        assert_eq!(sink.bumps.load(Ordering::SeqCst), 1, "准入后必须计数一次");
    }
}
