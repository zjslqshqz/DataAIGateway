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

pub mod api_key;
pub mod archive;
pub mod audit;
pub mod datasource;
pub mod external_target;
pub mod page;
pub mod quota;
pub mod retention;
pub mod role_grant;
pub mod settings;
pub mod sort;
pub mod tenant;
pub mod tool_policy;
pub mod user;

use platform_core::PlatformError;
use sqlx::PgPool;

pub use api_key::{hash_api_key, ApiKey, ApiKeyRepo, NewApiKey, NewApiKeyResult};
pub use archive::{ArchiveWriter, CSV_HEADER};
pub use audit::{AuditLog, AuditQuery, AuditRepo, AuditSort, NewAuditLog};
pub use datasource::{DataSourceFilter, DataSourceRecord, DataSourceRepo, DataSourceSort};
pub use external_target::{
    ExternalTarget, ExternalTargetRepo, ExternalTransport, NewExternalTarget,
};
pub use page::Page;
pub use quota::QuotaRepo;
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
pub use tenant::{NewTenant, Tenant, TenantCascadeCounts, TenantRepo, TenantSort};
pub use tool_policy::{NewToolPolicy, ToolPolicyRecord, ToolPolicyRepo};
pub use user::{NewUser, User, UserRepo, UserSort};

/// Embedded migrations (`migrations/001..008`). Run once at startup (BE-17) or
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

    pub fn settings(&self) -> SettingsRepo {
        SettingsRepo::new(self.pool.clone())
    }

    pub fn external_targets(&self) -> ExternalTargetRepo {
        ExternalTargetRepo::new(self.pool.clone())
    }

    pub fn tool_policies(&self) -> ToolPolicyRepo {
        ToolPolicyRepo::new(self.pool.clone())
    }

    pub fn quota(&self) -> QuotaRepo {
        QuotaRepo::new(self.pool.clone())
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
}
