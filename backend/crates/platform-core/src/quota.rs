//! Daily-quota counting sink (interfaces v2 §10.2).
//!
//! The gateway enforces per-tool daily quotas but must not depend on
//! `platform-storage`; it reaches the counters through this trait instead,
//! exactly like it reaches audit persistence through `AuditSink`. The SQL-backed
//! implementation lives in `platform-storage` (`QuotaRepo`), so `platform-server`
//! only has to inject it.
//!
//! Uniqueness is `(tenant_id, datasource_id, tool_name, day)`: each UTC day is
//! a fresh row, so a new day resets the count without any scheduled job.

use async_trait::async_trait;
use chrono::NaiveDate;

use crate::PlatformError;

/// Reads and advances the per-tool daily counters for one scope and day.
#[async_trait]
pub trait QuotaSink: Send + Sync {
    /// Calls already counted for `(tenant, data source, tool)` on `day`.
    /// `0` when nothing has been counted yet.
    async fn used(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
        day: NaiveDate,
    ) -> Result<u64, PlatformError>;

    /// Atomically add one call and return the new day's count.
    ///
    /// Quota enforcement calls this only after [`QuotaSink::used`] confirmed the
    /// budget is not spent (§10.2 "先校验后自增"); usage accounting calls it for
    /// **every** admitted call, even when no `daily_quota` is configured (§24.2).
    async fn bump(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
        day: NaiveDate,
    ) -> Result<u64, PlatformError>;
}
