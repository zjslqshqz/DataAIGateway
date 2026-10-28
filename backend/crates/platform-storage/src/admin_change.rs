//! `admin_changes`: append-only log of admin writes (A1, `interfaces.md` §22).
//!
//! Every row answers two questions: **who** changed a permission-bearing
//! resource (`actor_user_id` / `actor_role`) and **what** the value was before
//! and after (`before` / `after`). `reversible` marks rows the API may undo;
//! `rolled_back_at` is stamped when a rollback consumed the row, so the same
//! change can never be applied twice.

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::page::Page;

/// One recorded admin change.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AdminChange {
    pub id: i64,
    pub tenant_id: String,
    pub actor_user_id: Option<String>,
    pub actor_role: String,
    /// Stable action name, e.g. `user.role` / `role_grants.replace` (§22.1).
    pub action: String,
    /// Resource id the change applies to (user id, role name, …).
    pub target: Option<String>,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    /// Whether `POST /api/v1/admin-changes/{id}/rollback` accepts this row.
    pub reversible: bool,
    /// Set when a rollback consumed this row (never rolled back twice).
    pub rolled_back_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Payload for [`AdminChangeRepo::record`].
#[derive(Debug, Clone)]
pub struct NewAdminChange {
    pub tenant_id: String,
    pub actor_user_id: Option<String>,
    pub actor_role: String,
    pub action: String,
    pub target: Option<String>,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    pub reversible: bool,
}

impl NewAdminChange {
    pub fn new(
        tenant_id: impl Into<String>,
        actor_role: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            actor_user_id: None,
            actor_role: actor_role.into(),
            action: action.into(),
            target: None,
            before: None,
            after: None,
            reversible: false,
        }
    }

    pub fn with_actor(mut self, user_id: Option<String>) -> Self {
        self.actor_user_id = user_id;
        self
    }

    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    pub fn with_before(mut self, before: serde_json::Value) -> Self {
        self.before = Some(before);
        self
    }

    pub fn with_after(mut self, after: serde_json::Value) -> Self {
        self.after = Some(after);
        self
    }

    pub fn reversible(mut self, reversible: bool) -> Self {
        self.reversible = reversible;
        self
    }
}

/// Filter + pagination for [`AdminChangeRepo::query`].
#[derive(Debug, Clone)]
pub struct AdminChangeQuery {
    pub tenant_id: String,
    pub action: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl AdminChangeQuery {
    pub fn for_tenant(tenant_id: impl Into<String>) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            action: None,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Clone)]
pub struct AdminChangeRepo {
    pool: PgPool,
}

const COLUMNS: &str = "id, tenant_id, actor_user_id, actor_role, action, target, before, after, \
     reversible, rolled_back_at, created_at";

impl AdminChangeRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Append one change; returns its id.
    pub async fn record(&self, change: &NewAdminChange) -> Result<i64, PlatformError> {
        let id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO admin_changes \
             (tenant_id, actor_user_id, actor_role, action, target, before, after, reversible) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
        )
        .bind(&change.tenant_id)
        .bind(&change.actor_user_id)
        .bind(&change.actor_role)
        .bind(&change.action)
        .bind(&change.target)
        .bind(&change.before)
        .bind(&change.after)
        .bind(change.reversible)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Newest first, plus the total matching count.
    pub async fn query(
        &self,
        filter: &AdminChangeQuery,
    ) -> Result<Page<AdminChange>, PlatformError> {
        let mut count_qb = QueryBuilder::<Postgres>::new(
            "SELECT COUNT(*)::BIGINT FROM admin_changes WHERE tenant_id = ",
        );
        count_qb.push_bind(&filter.tenant_id);
        if let Some(action) = &filter.action {
            count_qb.push(" AND action = ").push_bind(action);
        }
        let total: i64 = count_qb.build_query_scalar().fetch_one(&self.pool).await?;

        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {COLUMNS} FROM admin_changes WHERE tenant_id = "
        ));
        qb.push_bind(&filter.tenant_id);
        if let Some(action) = &filter.action {
            qb.push(" AND action = ").push_bind(action);
        }
        qb.push(" ORDER BY created_at DESC, id DESC LIMIT ")
            .push_bind(filter.limit)
            .push(" OFFSET ")
            .push_bind(filter.offset);

        let items = qb
            .build_query_as::<AdminChange>()
            .fetch_all(&self.pool)
            .await?;
        Ok(Page::new(items, total))
    }

    /// One row scoped to a tenant (§15.1: a cross-tenant id is a 404).
    pub async fn get(
        &self,
        tenant_id: &str,
        id: i64,
    ) -> Result<Option<AdminChange>, PlatformError> {
        let sql = format!("SELECT {COLUMNS} FROM admin_changes WHERE tenant_id = $1 AND id = $2");
        let row = sqlx::query_as::<_, AdminChange>(sqlx::AssertSqlSafe(sql))
            .bind(tenant_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// Mark a row rolled back. `false` means it was already consumed (or gone),
    /// which the handler turns into a 409.
    pub async fn mark_rolled_back(&self, tenant_id: &str, id: i64) -> Result<bool, PlatformError> {
        let result = sqlx::query(
            "UPDATE admin_changes SET rolled_back_at = NOW() \
             WHERE tenant_id = $1 AND id = $2 AND rolled_back_at IS NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
