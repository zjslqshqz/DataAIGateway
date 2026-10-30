//! `role_grants` table (interfaces.md v2 §11) — per-tenant role overrides.
//!
//! Storage only persists; the authorization rule itself lives in
//! `platform_core::GrantStore`, which `platform-server` loads this table into at
//! startup and `PUT /api/v1/roles/{role}/grants` refreshes in place.

use std::str::FromStr;

use platform_core::{Grant, GrantKind, GrantTable, PlatformError, Role};
use sqlx::PgPool;

use crate::state_version::{StateVersionRepo, KEY_ROLE_GRANTS};

/// One persisted grant row, as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RoleGrantRecord {
    pub tenant_id: String,
    pub role: String,
    pub kind: String,
    pub target: String,
    pub allow: bool,
}

impl RoleGrantRecord {
    /// Parse the DB strings into the shared types. The `CHECK` constraints keep
    /// these in range, so a failure means the schema drifted.
    pub fn role(&self) -> Result<Role, PlatformError> {
        Role::from_str(&self.role)
    }

    pub fn grant(&self) -> Result<Grant, PlatformError> {
        Ok(Grant::new(
            GrantKind::from_str(&self.kind)?,
            self.target.clone(),
            self.allow,
        ))
    }
}

#[derive(Clone)]
pub struct RoleGrantRepo {
    pool: PgPool,
}

impl RoleGrantRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Every grant, for loading the in-memory [`GrantTable`] at startup.
    pub async fn list_all(&self) -> Result<Vec<RoleGrantRecord>, PlatformError> {
        let rows = sqlx::query_as::<_, RoleGrantRecord>(
            "SELECT tenant_id, role, kind, target, allow FROM role_grants \
             ORDER BY tenant_id, role, kind, target",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// The grants configured for one role in one tenant.
    pub async fn list_for_role(
        &self,
        tenant_id: &str,
        role: Role,
    ) -> Result<Vec<RoleGrantRecord>, PlatformError> {
        let rows = sqlx::query_as::<_, RoleGrantRecord>(
            "SELECT tenant_id, role, kind, target, allow FROM role_grants \
             WHERE tenant_id = $1 AND role = $2 ORDER BY kind, target",
        )
        .bind(tenant_id)
        .bind(role.as_str())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Replace **every** grant for one role in one tenant (§11.1: `PUT` is a
    /// wholesale replacement, not a merge). Delete + insert run in one
    /// transaction, so a partial write can never leave the role half-configured.
    pub async fn replace_for_role(
        &self,
        tenant_id: &str,
        role: Role,
        grants: &[Grant],
    ) -> Result<(), PlatformError> {
        let mut tx = self.pool.begin().await?;

        sqlx::query("DELETE FROM role_grants WHERE tenant_id = $1 AND role = $2")
            .bind(tenant_id)
            .bind(role.as_str())
            .execute(&mut *tx)
            .await?;

        for grant in grants {
            sqlx::query(
                "INSERT INTO role_grants (tenant_id, role, kind, target, allow) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(tenant_id)
            .bind(role.as_str())
            .bind(grant.kind.as_str())
            .bind(&grant.target)
            .bind(grant.allow)
            .execute(&mut *tx)
            .await?;
        }

        // Same transaction as the write: a committed grant change always
        // carries a new version (dev-plan-v5 §4.1).
        StateVersionRepo::bump_in_tx(&mut tx, KEY_ROLE_GRANTS).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Load every grant into a [`GrantTable`] for [`GrantStore::replace`].
    ///
    /// [`GrantStore::replace`]: platform_core::GrantStore::replace
    pub async fn load_table(&self) -> Result<GrantTable, PlatformError> {
        let mut table = GrantTable::new();
        for record in self.list_all().await? {
            table.insert(record.tenant_id.clone(), record.role()?, record.grant()?);
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: &str, target: &str, allow: bool) -> RoleGrantRecord {
        RoleGrantRecord {
            tenant_id: "t1".into(),
            role: "operator".into(),
            kind: kind.into(),
            target: target.into(),
            allow,
        }
    }

    #[test]
    fn record_parses_into_shared_types() {
        let parsed = record("operation", "audit:read", false).grant().unwrap();
        assert_eq!(parsed.kind, GrantKind::Operation);
        assert_eq!(parsed.target, "audit:read");
        assert!(!parsed.allow);

        assert_eq!(
            record("tool", "execute_query", true).role().unwrap(),
            Role::Operator
        );
    }

    #[test]
    fn unknown_db_values_are_rejected() {
        assert!(record("table", "x", true).grant().is_err());
        let mut bad = record("tool", "x", true);
        bad.role = "superuser".into();
        assert!(bad.role().is_err());
    }
}
