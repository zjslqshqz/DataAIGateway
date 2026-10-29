//! `audit_logs` table: append a call record, query with filters + pagination (BE-09).

use chrono::{DateTime, NaiveDate, Utc};
use platform_core::PlatformError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::page::Page;
use crate::sort::{order_clause, SortDirection, SortSpec};

/// A recorded MCP tool call.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AuditLog {
    pub id: i64,
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub tool_name: String,
    pub datasource_id: Option<String>,
    pub params: Option<serde_json::Value>,
    pub result_rows: Option<i32>,
    pub duration_ms: Option<i64>,
    /// Free-form outcome label, e.g. `ok` / `error` / `denied`.
    pub status: String,
    /// Why a failed call failed (only for `error` / `denied` / `rejected`;
    /// `ok` rows always carry `NULL`). Truncated to 512 chars on write
    /// (interfaces §19.4 #2).
    pub error_reason: Option<String>,
    /// Resolved from `users` at query time, never stored on the row
    /// (interfaces §19.4 #3). Absent for rows written by retention/archive
    /// paths that do not join users.
    #[sqlx(default)]
    pub username: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One UTC day of `audit_logs` activity (D1, `interfaces.md` §33).
///
/// Raw sums rather than averages: the caller weights days by sample count, so
/// the window average stays exact instead of averaging rounded per-day means.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AuditDaySummary {
    pub day: NaiveDate,
    pub calls: i64,
    /// Rows whose `status` is anything but `ok` (error / denied / rejected).
    pub failed: i64,
    pub duration_sum: i64,
    /// Rows that actually carried a `duration_ms` sample.
    pub duration_count: i64,
}

/// Payload for [`AuditRepo::record`].
#[derive(Debug, Clone)]
pub struct NewAuditLog {
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub tool_name: String,
    pub datasource_id: Option<String>,
    pub params: Option<serde_json::Value>,
    pub result_rows: Option<i32>,
    pub duration_ms: Option<i64>,
    pub status: String,
    /// Optional failure reason; ignored for `ok` and truncated to 512 chars.
    pub error_reason: Option<String>,
}

impl NewAuditLog {
    pub fn new(
        tenant_id: impl Into<String>,
        tool_name: impl Into<String>,
        status: impl Into<String>,
    ) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            user_id: None,
            tool_name: tool_name.into(),
            datasource_id: None,
            params: None,
            result_rows: None,
            duration_ms: None,
            status: status.into(),
            error_reason: None,
        }
    }

    pub fn with_user(mut self, user_id: impl Into<String>) -> Self {
        self.user_id = Some(user_id.into());
        self
    }

    pub fn with_datasource(mut self, datasource_id: impl Into<String>) -> Self {
        self.datasource_id = Some(datasource_id.into());
        self
    }

    pub fn with_params(mut self, params: serde_json::Value) -> Self {
        self.params = Some(params);
        self
    }

    pub fn with_result(mut self, rows: usize, duration_ms: u64) -> Self {
        self.result_rows = Some(rows as i32);
        self.duration_ms = Some(duration_ms as i64);
        self
    }

    /// Attach a failure reason. Ignored on write unless the status is
    /// `error` / `denied` / `rejected` (§19.4 #2); truncated to 512 chars.
    pub fn with_error_reason(mut self, reason: impl Into<String>) -> Self {
        self.error_reason = Some(reason.into());
        self
    }
}

/// Whitelisted sort columns for `GET /api/v1/audit/logs`
/// (`docs/interfaces.md` §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditSort {
    CreatedAt,
    ToolName,
    Status,
    DurationMs,
    ResultRows,
}

impl AuditSort {
    /// `sort_by` whitelist exposed to the admin layer; anything else is a 400.
    pub const WHITELIST: &'static [(&'static str, AuditSort)] = &[
        ("created_at", AuditSort::CreatedAt),
        ("tool_name", AuditSort::ToolName),
        ("status", AuditSort::Status),
        ("duration_ms", AuditSort::DurationMs),
        ("result_rows", AuditSort::ResultRows),
    ];

    fn column(self) -> &'static str {
        match self {
            Self::CreatedAt => "created_at",
            Self::ToolName => "tool_name",
            Self::Status => "status",
            Self::DurationMs => "duration_ms",
            Self::ResultRows => "result_rows",
        }
    }
}

/// Filter + pagination for [`AuditRepo::query`]. `tenant_id` is mandatory so a
/// query can never leak another tenant's logs.
#[derive(Debug, Clone)]
pub struct AuditQuery {
    pub tenant_id: String,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub tool_name: Option<String>,
    pub status: Option<String>,
    pub datasource_id: Option<String>,
    /// Validated server-side sort (§2.1); `None` keeps `created_at DESC`.
    pub sort: Option<SortSpec<AuditSort>>,
    pub limit: i64,
    pub offset: i64,
}

impl AuditQuery {
    pub fn for_tenant(tenant_id: impl Into<String>) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            from: None,
            to: None,
            tool_name: None,
            status: None,
            datasource_id: None,
            sort: None,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Clone)]
pub struct AuditRepo {
    pool: PgPool,
}

impl AuditRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Append one audit record; returns the generated `id`.
    pub async fn record(&self, entry: &NewAuditLog) -> Result<i64, PlatformError> {
        let error_reason = audit_error_reason(&entry.status, entry.error_reason.as_deref());
        let id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO audit_logs \
             (tenant_id, user_id, tool_name, datasource_id, params, result_rows, duration_ms, \
              status, error_reason) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(&entry.tenant_id)
        .bind(&entry.user_id)
        .bind(&entry.tool_name)
        .bind(&entry.datasource_id)
        .bind(&entry.params)
        .bind(entry.result_rows)
        .bind(entry.duration_ms)
        .bind(&entry.status)
        .bind(&error_reason)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Filtered, paginated query. Newest first, plus the total matching count.
    /// Per-UTC-day activity for the dashboard (D1, `interfaces.md` §33).
    ///
    /// `from` / `to` are inclusive UTC dates; only days with rows come back, so
    /// the caller fills the gaps (a missing day means "no calls", not "unknown").
    pub async fn daily_summary(
        &self,
        tenant_id: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<AuditDaySummary>, PlatformError> {
        let start: DateTime<Utc> = from
            .and_hms_opt(0, 0, 0)
            .map(|dt| DateTime::from_naive_utc_and_offset(dt, Utc))
            .ok_or_else(|| PlatformError::Internal("invalid summary start date".into()))?;
        let end: DateTime<Utc> = (to + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .map(|dt| DateTime::from_naive_utc_and_offset(dt, Utc))
            .ok_or_else(|| PlatformError::Internal("invalid summary end date".into()))?;

        let rows = sqlx::query_as::<_, AuditDaySummary>(
            "SELECT (created_at AT TIME ZONE 'UTC')::date AS day, \
                    COUNT(*)::BIGINT AS calls, \
                    COUNT(*) FILTER (WHERE status <> 'ok')::BIGINT AS failed, \
                    COALESCE(SUM(duration_ms), 0)::BIGINT AS duration_sum, \
                    COUNT(duration_ms)::BIGINT AS duration_count \
             FROM audit_logs \
             WHERE tenant_id = $1 AND created_at >= $2 AND created_at < $3 \
             GROUP BY 1 ORDER BY 1",
        )
        .bind(tenant_id)
        .bind(start)
        .bind(end)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn query(&self, filter: &AuditQuery) -> Result<Page<AuditLog>, PlatformError> {
        let mut count_qb = QueryBuilder::<Postgres>::new(
            "SELECT COUNT(*)::BIGINT FROM audit_logs WHERE tenant_id = ",
        );
        count_qb.push_bind(&filter.tenant_id);
        push_filters(&mut count_qb, filter);
        let total: i64 = count_qb.build_query_scalar().fetch_one(&self.pool).await?;

        let mut qb = QueryBuilder::<Postgres>::new(
            "SELECT id, tenant_id, user_id, tool_name, datasource_id, params, result_rows, \
             duration_ms, status, error_reason, created_at FROM audit_logs WHERE tenant_id = ",
        );
        qb.push_bind(&filter.tenant_id);
        push_filters(&mut qb, filter);
        let order = match filter.sort {
            Some(spec) => order_clause(spec.field.column(), spec.direction),
            None => order_clause("created_at", SortDirection::Desc),
        };
        qb.push(" ORDER BY ")
            .push(order)
            .push(" LIMIT ")
            .push_bind(filter.limit)
            .push(" OFFSET ")
            .push_bind(filter.offset);

        let mut items = qb
            .build_query_as::<AuditLog>()
            .fetch_all(&self.pool)
            .await?;
        // One batched lookup per page (§19.4 #6) — never per row.
        self.hydrate_usernames(&filter.tenant_id, &mut items)
            .await?;
        Ok(Page::new(items, total))
    }

    /// Fill `username` for one page of rows with a single tenant-scoped query
    /// (§19.4 #3/#6). `user_id` is free-form text: ids that are not UUIDs (or
    /// rows whose user was deleted) simply stay `None` — the lookup cannot fail
    /// on shape, only on the database connection.
    async fn hydrate_usernames(
        &self,
        tenant_id: &str,
        items: &mut [AuditLog],
    ) -> Result<(), PlatformError> {
        let mut ids: Vec<String> = items
            .iter()
            .filter_map(|row| row.user_id.clone())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        ids.sort_unstable();
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, username FROM users WHERE tenant_id = $1 AND id = ANY($2)")
                .bind(tenant_id)
                .bind(&ids)
                .fetch_all(&self.pool)
                .await?;
        let by_id: std::collections::HashMap<String, String> = rows.into_iter().collect();
        for row in items.iter_mut() {
            row.username = row.user_id.as_ref().and_then(|id| by_id.get(id)).cloned();
        }
        Ok(())
    }

    /// Oldest-first batch of rows created strictly before `cutoff`, capped at
    /// `limit`. Backs the retention task (`crate::retention`).
    pub async fn fetch_older_than(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<AuditLog>, PlatformError> {
        let rows = sqlx::query_as::<_, AuditLog>(
            "SELECT id, tenant_id, user_id, tool_name, datasource_id, params, result_rows, \
             duration_ms, status, error_reason, created_at FROM audit_logs \
             WHERE created_at < $1 ORDER BY created_at ASC, id ASC LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Oldest-first batch restricted to a **single tenant** (BE3,
    /// `interfaces.md` §17.3): same window and ordering as
    /// [`AuditRepo::fetch_older_than`], plus `AND tenant_id = $2`. Backs
    /// `crate::retention::purge_tenant_once`.
    pub async fn fetch_older_than_for_tenant(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
        tenant_id: &str,
    ) -> Result<Vec<AuditLog>, PlatformError> {
        let rows = sqlx::query_as::<_, AuditLog>(
            "SELECT id, tenant_id, user_id, tool_name, datasource_id, params, result_rows, \
             duration_ms, status, error_reason, created_at FROM audit_logs \
             WHERE created_at < $1 AND tenant_id = $2 ORDER BY created_at ASC, id ASC LIMIT $3",
        )
        .bind(cutoff)
        .bind(tenant_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Oldest-first batch that **excludes** the given tenants (BE3,
    /// `interfaces.md` §17.3): the global retention pass skips tenants that
    /// carry their own `audit.retention_days.<tenant>` override, so a shorter
    /// global window can never delete rows a longer per-tenant window still
    /// protects.
    ///
    /// An **empty** `excluded` list degrades to "no exclusion at all": the
    /// clause is omitted rather than sent as an empty array, so the result is
    /// identical to [`AuditRepo::fetch_older_than`] (never an empty result
    /// set). The list is bound as one array parameter (`<> ALL($1)`).
    pub async fn fetch_older_than_excluding(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
        excluded: &[String],
    ) -> Result<Vec<AuditLog>, PlatformError> {
        let mut qb = QueryBuilder::<Postgres>::new(
            "SELECT id, tenant_id, user_id, tool_name, datasource_id, params, result_rows, \
             duration_ms, status, error_reason, created_at FROM audit_logs WHERE created_at < ",
        );
        qb.push_bind(cutoff);
        if !excluded.is_empty() {
            qb.push(" AND tenant_id <> ALL(")
                .push_bind(excluded.to_vec())
                .push(")");
        }
        qb.push(" ORDER BY created_at ASC, id ASC LIMIT ")
            .push_bind(limit);
        let rows = qb
            .build_query_as::<AuditLog>()
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// Rows created strictly before `cutoff`, counted without touching them.
    /// Backs the `audit purge --dry-run` preview (`crate::retention`).
    pub async fn count_older_than(&self, cutoff: DateTime<Utc>) -> Result<u64, PlatformError> {
        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)::BIGINT FROM audit_logs WHERE created_at < $1",
        )
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await?;
        Ok(count as u64)
    }

    /// Rows of **one tenant** created strictly before `cutoff`, counted
    /// without touching them. Backs the tenant-scoped
    /// `audit purge --tenant --dry-run` preview (BE3).
    pub async fn count_older_than_for_tenant(
        &self,
        cutoff: DateTime<Utc>,
        tenant_id: &str,
    ) -> Result<u64, PlatformError> {
        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)::BIGINT FROM audit_logs WHERE created_at < $1 AND tenant_id = $2",
        )
        .bind(cutoff)
        .bind(tenant_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count as u64)
    }

    /// Oldest-first batch of **every** row of one tenant, independent of the
    /// retention window (BE4, `docs/interfaces.md` §5.4.1).
    ///
    /// Paginated by id cursor (`id > after_id`, `after_id = 0` starts at the
    /// beginning) so a full export / archive never loads the whole history into
    /// memory. Callers loop until a batch comes back short or empty and use the
    /// last row's `id` as the next cursor.
    pub async fn fetch_all_for_tenant(
        &self,
        tenant_id: &str,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<AuditLog>, PlatformError> {
        let rows = sqlx::query_as::<_, AuditLog>(
            "SELECT id, tenant_id, user_id, tool_name, datasource_id, params, result_rows, \
             duration_ms, status, error_reason, created_at FROM audit_logs \
             WHERE tenant_id = $1 AND id > $2 ORDER BY id ASC LIMIT $3",
        )
        .bind(tenant_id)
        .bind(after_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Delete the given rows by id in a single transaction. Returns the number
    /// of rows actually removed; an empty `ids` is a no-op returning `0`.
    pub async fn delete_ids(&self, ids: &[i64]) -> Result<u64, PlatformError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        let affected = sqlx::query("DELETE FROM audit_logs WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(affected)
    }
}

/// Appends the optional WHERE clauses shared by the count and page queries.
/// Cap for `error_reason` (§19.4 #2): 512 **characters** (not bytes), so the
/// cut always lands on a char boundary.
const MAX_ERROR_REASON_CHARS: usize = 512;

/// Normalise the failure reason before it is stored (§19.4 #2):
/// only `error` / `denied` / `rejected` rows may carry one, blank reasons
/// become `NULL`, and anything longer than 512 chars is truncated on a char
/// boundary (no ellipsis — the stored value stays ≤ 512 chars).
fn audit_error_reason(status: &str, reason: Option<&str>) -> Option<String> {
    if !matches!(status, "error" | "denied" | "rejected") {
        return None;
    }
    let reason = reason?.trim();
    if reason.is_empty() {
        return None;
    }
    Some(reason.chars().take(MAX_ERROR_REASON_CHARS).collect())
}

fn push_filters(qb: &mut QueryBuilder<Postgres>, filter: &AuditQuery) {
    if let Some(from) = filter.from {
        qb.push(" AND created_at >= ").push_bind(from);
    }
    if let Some(to) = filter.to {
        qb.push(" AND created_at <= ").push_bind(to);
    }
    if let Some(tool) = &filter.tool_name {
        qb.push(" AND tool_name = ").push_bind(tool);
    }
    if let Some(status) = &filter.status {
        qb.push(" AND status = ").push_bind(status);
    }
    if let Some(ds) = &filter.datasource_id {
        qb.push(" AND datasource_id = ").push_bind(ds);
    }
}
