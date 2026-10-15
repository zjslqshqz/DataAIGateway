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

    /// Every tenant, newest first (`docs/interfaces.md` §5.4).
    pub async fn list(&self) -> Result<Vec<Tenant>, PlatformError> {
        let tenants = sqlx::query_as::<_, Tenant>(
            "SELECT id, name, created_at FROM tenants ORDER BY created_at DESC, id DESC",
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

    /// One page of tenants, **newest first**. `id` breaks ties so paging is
    /// stable (`docs/interfaces.md` §5.4).
    pub async fn list_page(&self, limit: i64, offset: i64) -> Result<Vec<Tenant>, PlatformError> {
        let tenants = sqlx::query_as::<_, Tenant>(
            "SELECT id, name, created_at FROM tenants \
             ORDER BY created_at DESC, id DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        Ok(tenants)
    }

    pub async fn count(&self) -> Result<i64, PlatformError> {
        let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*)::BIGINT FROM tenants")
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// Rename a tenant. `false` when `id` does not exist.
    pub async fn update_name(&self, id: &str, name: &str) -> Result<bool, PlatformError> {
        let result = sqlx::query("UPDATE tenants SET name = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Delete `id` **only when it owns no rows anywhere** (`docs/interfaces.md`
    /// §5.4). Returns `true` on delete, `false` when the tenant is unknown, and
    /// `Err(PlatformError::Conflict)` when it still has rows.
    ///
    /// The emptiness check and the delete share one transaction, so a concurrent
    /// insert cannot slip between them. It covers the FK-backed tables
    /// (`users` / `datasources` / `api_keys` / `external_mcp_targets`) *and* the
    /// tenant-scoped tables that carry `tenant_id` without a foreign key, so a
    /// delete never leaves orphans behind.
    pub async fn delete_if_empty(&self, id: &str) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;

        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM users               WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM datasources          WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM api_keys             WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM external_mcp_targets WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM audit_logs           WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM settings             WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM tool_policies        WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM role_grants          WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM tool_usage_daily    WHERE tenant_id = $1
            )",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;

        if occupied {
            return Err(PlatformError::Conflict(format!(
                "tenant `{id}` still owns rows; empty it before deleting"
            )));
        }

        let result = sqlx::query("DELETE FROM tenants WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tenant_carries_id_and_name() {
        let new = NewTenant::new("acme", "Acme Corp");
        assert_eq!(new.id, "acme");
        assert_eq!(new.name, "Acme Corp");
    }
}
