//! Audit record model and sink abstraction (BE-06).
//!
//! The gateway records one [`AuditRecord`] per MCP tool call. Persistence is
//! delegated to an [`AuditSink`] so the gateway does not depend on the storage
//! crate's `AuditRepo` directly; `platform-server` wires the SQL-backed sink.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use platform_core::PlatformError;

/// Outcome status recorded for a tool call.
pub mod status {
    /// The call completed successfully.
    pub const OK: &str = "ok";
    /// The call failed (validation, backend error, timeout, …).
    pub const ERROR: &str = "error";
    /// The call was rejected by the read-only guard.
    pub const REJECTED: &str = "rejected";
}

/// One audit entry. Mirrors the `audit_logs` table (§BE-09).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub tool_name: String,
    pub datasource_id: Option<String>,
    pub params: Option<serde_json::Value>,
    pub result_rows: Option<i64>,
    pub duration_ms: i64,
    pub status: String,
    /// Why the call failed; only meaningful for `error` / `denied` / `rejected`
    /// (§19.4 #2). Persisted as-is by the sink, which truncates and drops it for
    /// `ok` rows.
    pub error_reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl AuditRecord {
    /// Start a record for a tool call. `created_at` is stamped now.
    pub fn new(
        tenant_id: impl Into<String>,
        user_id: Option<String>,
        tool_name: impl Into<String>,
    ) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            user_id,
            tool_name: tool_name.into(),
            datasource_id: None,
            params: None,
            result_rows: None,
            duration_ms: 0,
            status: status::OK.to_string(),
            error_reason: None,
            created_at: Utc::now(),
        }
    }

    pub fn with_datasource(mut self, datasource_id: impl Into<String>) -> Self {
        self.datasource_id = Some(datasource_id.into());
        self
    }

    pub fn with_params(mut self, params: serde_json::Value) -> Self {
        self.params = Some(params);
        self
    }

    /// Attach the failure reason (§19.4 #2); the sink drops it for `ok` rows.
    pub fn with_error_reason(mut self, reason: impl Into<String>) -> Self {
        self.error_reason = Some(reason.into());
        self
    }

    /// Finish the record with the observed outcome.
    pub fn with_outcome(
        mut self,
        duration_ms: i64,
        result_rows: Option<i64>,
        status: impl Into<String>,
    ) -> Self {
        self.duration_ms = duration_ms;
        self.result_rows = result_rows;
        self.status = status.into();
        self
    }
}

/// Destination for audit records. Implemented by the storage-backed sink in
/// `platform-server`; a no-op sink is used when auditing is disabled.
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn record(&self, record: AuditRecord) -> Result<(), PlatformError>;
}

/// Discards every record (used when `audit.enabled == false`).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAuditSink;

#[async_trait]
impl AuditSink for NoopAuditSink {
    async fn record(&self, _record: AuditRecord) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn noop_sink_accepts_records() {
        let sink = NoopAuditSink;
        let rec = AuditRecord::new("t1", Some("u1".into()), "list_tables")
            .with_datasource("ds-a")
            .with_outcome(12, Some(7), status::OK);
        assert_eq!(rec.datasource_id.as_deref(), Some("ds-a"));
        assert_eq!(rec.result_rows, Some(7));
        assert!(sink.record(rec).await.is_ok());
    }

    #[test]
    fn builder_sets_fields() {
        let rec = AuditRecord::new("t1", None, "execute_query").with_params(serde_json::json!({
            "sql": "SELECT 1"
        }));
        assert!(rec.params.is_some());
        assert_eq!(rec.user_id, None);
        assert_eq!(rec.status, status::OK);
    }
}
