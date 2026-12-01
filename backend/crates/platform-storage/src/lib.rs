//! platform-storage — platform metadata persistence.
//!
//! Owns the platform's own PostgreSQL schema and the repositories that every
//! other backend crate reads it through:
//!
//! * **BE-09** — [`TenantRepo`], [`UserRepo`], [`DataSourceRepo`], [`AuditRepo`],
//!   [`ApiKeyRepo`]
//! * **BE-15** — [`SettingsRepo`]
//! * **BE-16** — [`ExternalTargetRepo`]
//!
//! All repositories return [`platform_core::PlatformError`] and are cheap to
//! clone (each wraps a `sqlx::PgPool` handle, itself a reference-counted
//! handle). Construct them either directly with `XxxRepo::new(pool)` or through
//! the [`Storage`] facade.
//!
//! Lookups return `Option` (`None` = not found) so callers can map to a 404;
//! mutations that target a row return `bool` (`false` = no row matched).

pub mod admin_change;
pub mod ai_session;
pub mod api_key;
pub mod archive;
pub mod audit;
pub mod bootstrap;
pub mod column_mask;
pub mod datasource;
pub mod datasource_doc;
pub mod external_target;
pub mod mask_policy;
pub mod page;
pub mod quota;
pub mod retention;
pub mod role_grant;
pub mod settings;
pub mod sort;
pub mod state_version;
pub mod support_session;
pub mod tag;
pub mod tenant;
pub mod tool_policy;
pub mod user;

use platform_core::PlatformError;
use sqlx::PgPool;

pub use admin_change::{AdminChange, AdminChangeQuery, AdminChangeRepo, NewAdminChange};
pub use ai_session::{
    AiMessage, AiPromptTemplate, AiSession, AiSessionRepo, AiSessionSummary, AiToolCall,
    NewAiPromptTemplate, NewAiSession, NewToolCall,
};
pub use api_key::{hash_api_key, ApiKey, ApiKeyRepo, NewApiKey, NewApiKeyResult};
pub use archive::{ArchiveWriter, CSV_HEADER};
pub use audit::{AuditDaySummary, AuditLog, AuditQuery, AuditRepo, AuditSort, NewAuditLog};
pub use column_mask::{ColumnMask, ColumnMaskRepo, MaskStrategy};
pub use datasource::{DataSourceFilter, DataSourceRecord, DataSourceRepo, DataSourceSort};
pub use datasource_doc::{
    ArchiveOutcome, CreateRevisionOutcome, DatasourceDocRepo, DocRevision, DocStatus, DocTable,
    DocTableSummary, NewDocRevision, NewDocTable, PublishOutcome, UpdateTableOutcome,
};
pub use external_target::{
    ExternalTarget, ExternalTargetRepo, ExternalTransport, NewExternalTarget,
};
pub use mask_policy::{DeletePolicyOutcome, MaskPolicy, MaskPolicyRepo, MaskPolicySummary};
pub use page::Page;
pub use quota::QuotaRepo;
pub use quota::{UsageBucket, UsageSummary};
pub use retention::{
    count_expired, count_expired_for_tenant, purge_once, purge_tenant_once, retention_cutoff,
    run_retention_loop, with_retention_days, PurgeReport, GLOBAL_TENANT_LABEL,
};
pub use role_grant::{RoleGrantRecord, RoleGrantRepo};
pub use settings::{
    is_managed_key, is_valid_tenant_id, retention_override_tenant, SettingsRepo, MANAGED_KEYS,
    RETENTION_OVERRIDE_PREFIX,
};
pub use sort::{SortDirection, SortSpec};
pub use state_version::{StateVersionRepo, KEY_ROLE_GRANTS, KEY_TOOL_POLICIES};
pub use support_session::{NewSupportSession, SupportSession, SupportSessionRepo};
pub use tag::{
    DeleteOutcome as TagDeleteOutcome, RenameOutcome as TagRenameOutcome, TagCount, TagRepo,
};
pub use tenant::{NewTenant, Tenant, TenantCascadeCounts, TenantOverview, TenantRepo, TenantSort};
pub use tool_policy::{NewToolPolicy, ToolPolicyRecord, ToolPolicyRepo};
pub use user::{
    NewUser, TotpRotationRow, TotpSecret, TotpStatus, User, UserMutation, UserRepo, UserSort,
};

/// Embedded migrations (`migrations/001..012`). Run once at startup (BE-17) or
/// from tests: `platform_storage::migrator().run(&pool).await?`.
pub fn migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate!("./migrations")
}

/// Facade over the platform metadata database, exposing each repository.
///
/// ```no_run
/// # async fn demo(pool: sqlx::PgPool) -> Result<(), platform_core::PlatformError> {
/// let storage = platform_storage::Storage::new(pool);
/// storage.migrate().await?;
/// let tenants = storage.tenants().list().await?;
/// # let _ = tenants;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Storage {
    pool: PgPool,
}

impl Storage {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The underlying pool (e.g. to hand to a repo not covered by the facade).
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn tenants(&self) -> TenantRepo {
        TenantRepo::new(self.pool.clone())
    }

    pub fn users(&self) -> UserRepo {
        UserRepo::new(self.pool.clone())
    }

    pub fn datasources(&self) -> DataSourceRepo {
        DataSourceRepo::new(self.pool.clone())
    }

    pub fn audit(&self) -> AuditRepo {
        AuditRepo::new(self.pool.clone())
    }

    pub fn api_keys(&self) -> ApiKeyRepo {
        ApiKeyRepo::new(self.pool.clone())
    }

    /// Append-only admin change log (A1, `interfaces.md §22`).
    pub fn admin_changes(&self) -> AdminChangeRepo {
        AdminChangeRepo::new(self.pool.clone())
    }

    /// AI session workspace (§57): sessions, messages, tool calls, templates.
    pub fn ai_sessions(&self) -> AiSessionRepo {
        AiSessionRepo::new(self.pool.clone())
    }

    pub fn settings(&self) -> SettingsRepo {
        SettingsRepo::new(self.pool.clone())
    }

    pub fn external_targets(&self) -> ExternalTargetRepo {
        ExternalTargetRepo::new(self.pool.clone())
    }

    pub fn tool_policies(&self) -> ToolPolicyRepo {
        ToolPolicyRepo::new(self.pool.clone())
    }

    /// Runtime state versions (dev-plan-v5 §4.1): the cross-replica
    /// "did this snapshot change?" signal.
    pub fn state_version(&self) -> StateVersionRepo {
        StateVersionRepo::new(self.pool.clone())
    }

    pub fn quota(&self) -> QuotaRepo {
        QuotaRepo::new(self.pool.clone())
    }

    pub fn column_masks(&self) -> ColumnMaskRepo {
        ColumnMaskRepo::new(self.pool.clone())
    }

    /// §54: versioned data-source documentation.
    pub fn datasource_docs(&self) -> DatasourceDocRepo {
        DatasourceDocRepo::new(self.pool.clone())
    }

    /// §30: time-boxed read-only support windows.
    pub fn support_sessions(&self) -> SupportSessionRepo {
        SupportSessionRepo::new(self.pool.clone())
    }

    pub fn role_grants(&self) -> RoleGrantRepo {
        RoleGrantRepo::new(self.pool.clone())
    }

    /// Apply all pending migrations.
    pub async fn migrate(&self) -> Result<(), PlatformError> {
        migrator()
            .run(&self.pool)
            .await
            .map_err(|e| PlatformError::Internal(format!("migration failed: {e}")))
    }

    /// Versions embedded in **this build** that the database has not applied.
    ///
    /// Used by `PLATFORM_SKIP_MIGRATE` to fail fast when a pod is started against
    /// a schema that the migration Job has not touched yet: silently serving a
    /// stale schema is far worse than refusing to start. A missing
    /// `_sqlx_migrations` table means "nothing applied yet", i.e. everything is
    /// pending.
    ///
    /// The list is sorted so callers (and logs) see it in migration order.
    pub async fn pending_migrations(&self) -> Result<Vec<i64>, PlatformError> {
        let applied = self.applied_migrations().await?;
        Ok(pending_versions(&applied.into_iter().collect()))
    }

    /// Versions the database has applied successfully, ascending.
    ///
    /// Read-only; a missing `_sqlx_migrations` table (fresh database) yields an
    /// empty list, mirroring the pending check above.
    pub async fn applied_migrations(&self) -> Result<Vec<i64>, PlatformError> {
        let mut applied: Vec<i64> =
            match sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success")
                .fetch_all(&self.pool)
                .await
            {
                Ok(rows) => rows,
                // 42P01 = undefined_table: fresh database, no migrations ran yet.
                Err(sqlx::Error::Database(db)) if db.code().as_deref() == Some("42P01") => {
                    Vec::new()
                }
                Err(e) => {
                    return Err(PlatformError::Internal(format!(
                        "could not read migration history: {e}"
                    )))
                }
            };
        applied.sort_unstable();
        Ok(applied)
    }

    /// Versions the database has applied that **this build does not know about**,
    /// ascending (`interfaces.md` section 19.2).
    ///
    /// A non-empty list means the schema is newer than the binary — a rollback
    /// deployment. The server refuses to start on this instead of failing later
    /// on the first write to a column it cannot see.
    pub async fn unexpected_applied(&self) -> Result<Vec<i64>, PlatformError> {
        let applied: std::collections::HashSet<i64> =
            self.applied_migrations().await?.into_iter().collect();
        Ok(unexpected_versions(&applied))
    }
}

/// Latest version embedded in this build. `platform-cli db status` prints it
/// next to what the database has actually applied.
pub fn embedded_latest() -> i64 {
    migrator()
        .iter()
        .map(|migration| migration.version)
        .max()
        .expect("at least one embedded migration")
}

/// Versions embedded in this build that are absent from `applied`, ascending.
///
/// Split out from [`Storage::pending_migrations`] so the set arithmetic can be
/// unit-tested without a database.
fn pending_versions(applied: &std::collections::HashSet<i64>) -> Vec<i64> {
    let mut pending: Vec<i64> = migrator()
        .iter()
        .map(|migration| migration.version)
        .filter(|version| !applied.contains(version))
        .collect();
    pending.sort_unstable();
    pending
}

/// Versions in `applied` that this build has no migration for, ascending.
///
/// Split out from [`Storage::unexpected_applied`] so the arithmetic can be
/// unit-tested without a database.
fn unexpected_versions(applied: &std::collections::HashSet<i64>) -> Vec<i64> {
    let embedded: std::collections::HashSet<i64> = migrator()
        .iter()
        .map(|migration| migration.version)
        .collect();
    let mut unexpected: Vec<i64> = applied
        .iter()
        .copied()
        .filter(|version| !embedded.contains(version))
        .collect();
    unexpected.sort_unstable();
    unexpected
}

#[cfg(test)]
mod pending_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn everything_is_pending_on_a_fresh_database() {
        let pending = pending_versions(&HashSet::new());
        let embedded: Vec<i64> = migrator().iter().map(|m| m.version).collect();
        assert_eq!(pending.len(), embedded.len());
        assert!(pending.windows(2).all(|w| w[0] < w[1]), "ascending order");
    }

    #[test]
    fn applied_versions_are_subtracted() {
        let embedded: Vec<i64> = migrator().iter().map(|m| m.version).collect();
        let last = *embedded.last().expect("at least one migration");
        let applied: HashSet<i64> = embedded.iter().copied().filter(|v| *v != last).collect();
        assert_eq!(pending_versions(&applied), vec![last]);
    }

    #[test]
    fn fully_migrated_database_has_nothing_pending() {
        let applied: HashSet<i64> = migrator().iter().map(|m| m.version).collect();
        assert!(pending_versions(&applied).is_empty());
    }

    #[test]
    fn versions_from_a_newer_build_are_unexpected() {
        let mut applied: HashSet<i64> = migrator().iter().map(|m| m.version).collect();
        applied.insert(999);
        applied.insert(42);
        assert_eq!(unexpected_versions(&applied), vec![42, 999]);
    }

    #[test]
    fn embedded_versions_are_never_unexpected() {
        let applied: HashSet<i64> = migrator().iter().map(|m| m.version).collect();
        assert!(unexpected_versions(&applied).is_empty());
    }

    #[test]
    fn a_fresh_database_has_nothing_unexpected() {
        assert!(unexpected_versions(&HashSet::new()).is_empty());
    }

    #[test]
    fn embedded_latest_is_the_highest_embedded_version() {
        let highest = migrator()
            .iter()
            .map(|m| m.version)
            .max()
            .expect("at least one migration");
        assert_eq!(embedded_latest(), highest);
    }
}
