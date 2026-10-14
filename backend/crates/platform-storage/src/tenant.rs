//! `tenants` table CRUD (BE-09).

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// A tenant row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Tenant {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

/// Payload for [`TenantRepo::create`].
#[derive(Debug, Clone)]
pub struct NewTenant {
    pub id: String,
    pub name: String,
}

impl NewTenant {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

/// Repository over `tenants`. Cheap to clone (wraps a pooled handle).
#[derive(Clone)]
pub struct TenantRepo {
    pool: PgPool,
}

impl TenantRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, new: NewTenant) -> Result<Tenant, PlatformError> {
        let tenant = sqlx::query_as::<_, Tenant>(
            "INSERT INTO tenants (id, name) VALUES ($1, $2) \
             RETURNING id, name, created_at",
        )
        .bind(new.id)
        .bind(new.name)
        .fetch_one(&self.pool)
        .await?;
        Ok(tenant)
    }

    pub async fn get(&self, id: &str) -> Result<Option<Tenant>, PlatformError> {
        let tenant =
            sqlx::query_as::<_, Tenant>("SELECT id, name, created_at FROM tenants WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(tenant)
    }

    pub async fn list(&self) -> Result<Vec<Tenant>, PlatformError> {
        let tenants = sqlx::query_as::<_, Tenant>(
            "SELECT id, name, created_at FROM tenants ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(tenants)
    }

    /// Insert the tenant if it does not already exist (idempotent). Used by the
    /// CLI so `datasource add --tenant foo` works without a separate step.
    pub async fn ensure(&self, id: &str, name: &str) -> Result<(), PlatformError> {
        sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING")
            .bind(id)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
