//! SQL-backed [`AuditSink`]: persists tool-call records to `audit_logs`.
//!
//! The gateway deliberately stays free of `AuditRepo` (see
//! `platform_gateway::middleware::audit`); the concrete sink lives here, next to
//! the `/api/v1/audit` handlers that read the same table, and `platform-server`
//! wires it into the [`McpRouter`](platform_gateway::McpRouter).

use async_trait::async_trait;
use platform_core::PlatformError;
use platform_gateway::{AuditRecord, AuditSink};
use platform_storage::{AuditRepo, NewAuditLog};

/// Writes every [`AuditRecord`] to the `audit_logs` table.
#[derive(Clone)]
pub struct StorageAuditSink {
    repo: AuditRepo,
}

impl StorageAuditSink {
    pub fn new(repo: AuditRepo) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl AuditSink for StorageAuditSink {
    async fn record(&self, record: AuditRecord) -> Result<(), PlatformError> {
        let mut entry = NewAuditLog::new(record.tenant_id, record.tool_name, record.status);
        entry.user_id = record.user_id;
        entry.datasource_id = record.datasource_id;
        entry.params = record.params;
        entry.result_rows = record.result_rows.map(|rows| rows as i32);
        entry.duration_ms = Some(record.duration_ms);
        entry.error_reason = record.error_reason;
        self.repo.record(&entry).await?;
        Ok(())
    }
}
