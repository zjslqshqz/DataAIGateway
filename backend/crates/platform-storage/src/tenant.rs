//! `tenants` table CRUD (BE-09).

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use platform_core::PlatformError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::page::Page;
use crate::sort::{order_clause, SortDirection, SortSpec};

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

/// Row counts removed by [`TenantRepo::delete_cascade`] (BE4,
/// `docs/interfaces.md` §5.4.1, expanded by §5.4.2 on 2026-11-09).
///
/// One field per table, named after the table, so the admin API can expose this
/// struct verbatim as `data.deleted`. Every field is a `DELETE` row count; a
/// missing row is `0`, never omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantCascadeCounts {
    pub tool_usage_daily: u64,
    pub role_grants: u64,
    pub tool_policies: u64,
    pub settings: u64,
    pub audit_logs: u64,
    pub api_keys: u64,
    pub external_mcp_targets: u64,
    pub datasources: u64,
    pub column_masks: u64,
    pub admin_changes: u64,
    pub mask_policies: u64,
    pub tenant_tags: u64,
    pub users: u64,
    pub tenants: u64,
}

/// Per-tenant **counts** for the platform overview (E2 slice 2, §29).
///
/// This is the only cross-tenant read model in the admin API, so it carries
/// counts and nothing else: no data-source identity, no usernames, no
/// credentials. Adding a field here widens the escarpment — the contract
/// (§29.2) and the key-set assertion in
/// `platform-admin/tests/platform_overview_http.rs` must change with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantOverview {
    pub tenant_id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub datasources: i64,
    pub users: i64,
    pub api_keys: i64,
    pub mcp_targets: i64,
    /// Sum of `tool_usage_daily.count` over the requested window (§24.2 口径).
    pub calls: i64,
    /// Newest `admin_changes.created_at` for this tenant, if any.
    pub last_admin_change_at: Option<DateTime<Utc>>,
}

/// Whitelisted sort columns for `GET /api/v1/tenants` (`docs/interfaces.md` §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantSort {
    Name,
    CreatedAt,
}

impl TenantSort {
    /// `sort_by` whitelist exposed to the admin layer; anything else is a 400.
    pub const WHITELIST: &'static [(&'static str, TenantSort)] = &[
        ("name", TenantSort::Name),
        ("created_at", TenantSort::CreatedAt),
    ];

    fn column(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::CreatedAt => "created_at",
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

    /// One page of tenants, **newest first** by default. `id` breaks ties so
    /// paging is stable (`docs/interfaces.md` §5.4, §2.1).
    ///
    /// `sort` is produced by the handler from the §2.1 whitelist; `None` keeps
    /// the original newest-first order.
    pub async fn list_page(
        &self,
        sort: Option<SortSpec<TenantSort>>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Tenant>, PlatformError> {
        let order = match sort {
            Some(spec) => order_clause(spec.field.column(), spec.direction),
            None => order_clause("created_at", SortDirection::Desc),
        };
        let mut qb = QueryBuilder::<Postgres>::new("SELECT id, name, created_at FROM tenants");
        qb.push(" ORDER BY ").push(order);
        qb.push(" LIMIT ").push_bind(limit);
        qb.push(" OFFSET ").push_bind(offset);

        let tenants = qb.build_query_as::<Tenant>().fetch_all(&self.pool).await?;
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
    /// (`users` / `datasources` / `api_keys` / `external_mcp_targets`), the
    /// tenant-scoped tables without a foreign key, and the owned policy / change
    /// history (`mask_policies` / `admin_changes`, §5.4.2). Derived `column_masks`
    /// does not block the delete but is removed in the same transaction;
    /// `tenant_tags` cascades from `tenants`, so neither is left behind.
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
                UNION ALL SELECT 1 FROM mask_policies       WHERE tenant_id = $1
                UNION ALL SELECT 1 FROM admin_changes       WHERE tenant_id = $1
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

        // `column_masks` is derived data: it does not block the delete above,
        // but it has no foreign key and would otherwise be left behind. The
        // other derived table (`tenant_tags`) cascades from `tenants`.
        sqlx::query("DELETE FROM column_masks WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;

        let result = sqlx::query("DELETE FROM tenants WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    /// Delete `id` **and every row it owns** in one transaction (BE4,
    /// `docs/interfaces.md` §5.4.1, frozen 2026-10-27).
    ///
    /// Callers must have archived `audit_logs` first: this is the storage half
    /// of the explicit cascade, and it does not write archives itself.
    ///
    /// Rows are removed in dependency order — child tables before the parent
    /// `tenants` row — so the FK-backed tables (`users`, `datasources`,
    /// `api_keys`, `external_mcp_targets`) never trip `23503`:
    ///
    /// `column_masks → admin_changes → tool_usage_daily → role_grants →
    /// tool_policies → settings → audit_logs → api_keys → external_mcp_targets →
    /// datasources → mask_policies → tenant_tags → users → tenants`.
    ///
    /// `mask_policies` follows `datasources` because `datasources.mask_policy_id`
    /// is `ON DELETE RESTRICT`; `column_masks` / `admin_changes` have no foreign
    /// key and are deleted explicitly (§5.4.2).
    ///
    /// Any failing statement aborts the transaction, so either every table is
    /// cleared or nothing changes. The tenant row is locked (`FOR UPDATE`) for
    /// the duration, which also blocks concurrent FK-checking inserts into its
    /// child tables.
    ///
    /// Returns `None` (having deleted nothing) when `id` does not exist, so the
    /// caller can surface a `404`; otherwise the per-table delete counts.
    pub async fn delete_cascade(
        &self,
        id: &str,
    ) -> Result<Option<TenantCascadeCounts>, PlatformError> {
        let mut tx = self.pool.begin().await?;

        // Lock + existence check in one statement: a missing tenant rolls back
        // without touching a single table.
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        if existing.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }

        let column_masks = sqlx::query("DELETE FROM column_masks WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let admin_changes = sqlx::query("DELETE FROM admin_changes WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();

        let tool_usage_daily = sqlx::query("DELETE FROM tool_usage_daily WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let role_grants = sqlx::query("DELETE FROM role_grants WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let tool_policies = sqlx::query("DELETE FROM tool_policies WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let settings = sqlx::query("DELETE FROM settings WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let audit_logs = sqlx::query("DELETE FROM audit_logs WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let api_keys = sqlx::query("DELETE FROM api_keys WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let external_mcp_targets =
            sqlx::query("DELETE FROM external_mcp_targets WHERE tenant_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        let datasources = sqlx::query("DELETE FROM datasources WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let mask_policies = sqlx::query("DELETE FROM mask_policies WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let tenant_tags = sqlx::query("DELETE FROM tenant_tags WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let users = sqlx::query("DELETE FROM users WHERE tenant_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let tenants = sqlx::query("DELETE FROM tenants WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();

        tx.commit().await?;
        Ok(Some(TenantCascadeCounts {
            tool_usage_daily,
            role_grants,
            tool_policies,
            settings,
            audit_logs,
            api_keys,
            external_mcp_targets,
            datasources,
            column_masks,
            admin_changes,
            mask_policies,
            tenant_tags,
            users,
            tenants,
        }))
    }

    /// One page of per-tenant aggregates for the platform overview (§29.2).
    ///
    /// Ordering is by tenant id — the primary key, so paging is stable without a
    /// tie-breaker (§2). The cost is **six queries regardless of page size**: the
    /// tenant page, then one `GROUP BY` per counted table restricted to the ids
    /// on that page. No per-tenant round trip, which is why
    /// [`Self::cascade_counts`]-style single-tenant helpers are not reused here.
    pub async fn overview_page(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        limit: i64,
        offset: i64,
    ) -> Result<Page<TenantOverview>, PlatformError> {
        let total = self.count().await?;
        let page = sqlx::query_as::<_, Tenant>(
            "SELECT id, name, created_at FROM tenants ORDER BY id ASC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        if page.is_empty() {
            return Ok(Page::new(Vec::new(), total));
        }

        let ids: Vec<String> = page.iter().map(|tenant| tenant.id.clone()).collect();
        let datasources = self
            .counts_by_tenant(
                "SELECT tenant_id, COUNT(*)::BIGINT FROM datasources \
             WHERE tenant_id = ANY($1) GROUP BY tenant_id",
                &ids,
            )
            .await?;
        let users = self
            .counts_by_tenant(
                "SELECT tenant_id, COUNT(*)::BIGINT FROM users \
                 WHERE tenant_id = ANY($1) GROUP BY tenant_id",
                &ids,
            )
            .await?;
        let api_keys = self
            .counts_by_tenant(
                "SELECT tenant_id, COUNT(*)::BIGINT FROM api_keys \
                 WHERE tenant_id = ANY($1) GROUP BY tenant_id",
                &ids,
            )
            .await?;
        let mcp_targets = self
            .counts_by_tenant(
                "SELECT tenant_id, COUNT(*)::BIGINT FROM external_mcp_targets \
                 WHERE tenant_id = ANY($1) GROUP BY tenant_id",
                &ids,
            )
            .await?;

        let calls: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(
            "SELECT tenant_id, COALESCE(SUM(\"count\"), 0)::BIGINT FROM tool_usage_daily \
             WHERE tenant_id = ANY($1) AND \"day\" BETWEEN $2 AND $3 GROUP BY tenant_id",
        )
        .bind(&ids)
        .bind(from)
        .bind(to)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();

        let last_change: HashMap<String, Option<DateTime<Utc>>> =
            sqlx::query_as::<_, (String, Option<DateTime<Utc>>)>(
                "SELECT tenant_id, MAX(created_at) FROM admin_changes \
                 WHERE tenant_id = ANY($1) GROUP BY tenant_id",
            )
            .bind(&ids)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect();

        let items = page
            .into_iter()
            .map(|tenant| TenantOverview {
                datasources: datasources.get(&tenant.id).copied().unwrap_or(0),
                users: users.get(&tenant.id).copied().unwrap_or(0),
                api_keys: api_keys.get(&tenant.id).copied().unwrap_or(0),
                mcp_targets: mcp_targets.get(&tenant.id).copied().unwrap_or(0),
                calls: calls.get(&tenant.id).copied().unwrap_or(0),
                last_admin_change_at: last_change.get(&tenant.id).cloned().flatten(),
                tenant_id: tenant.id,
                name: tenant.name,
                created_at: tenant.created_at,
            })
            .collect();

        Ok(Page::new(items, total))
    }

    /// One `GROUP BY tenant_id` count, restricted to `ids`. The query is always
    /// a literal from this module — user input never reaches the SQL text.
    async fn counts_by_tenant(
        &self,
        query: &'static str,
        ids: &[String],
    ) -> Result<HashMap<String, i64>, PlatformError> {
        Ok(sqlx::query_as::<_, (String, i64)>(query)
            .bind(ids)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect())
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

    /// The admin API serialises these counts verbatim (`data.deleted`), so the
    /// field names are part of the frozen §5.4.1 shape (2026-10-27).
    #[test]
    fn cascade_counts_serialize_as_table_names() {
        let counts = TenantCascadeCounts {
            tool_usage_daily: 1,
            role_grants: 2,
            tool_policies: 3,
            settings: 4,
            audit_logs: 5,
            api_keys: 6,
            external_mcp_targets: 7,
            datasources: 8,
            column_masks: 10,
            admin_changes: 11,
            mask_policies: 12,
            tenant_tags: 13,
            users: 9,
            tenants: 1,
        };
        let json = serde_json::to_value(&counts).expect("counts should serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "tool_usage_daily": 1,
                "role_grants": 2,
                "tool_policies": 3,
                "settings": 4,
                "audit_logs": 5,
                "api_keys": 6,
                "external_mcp_targets": 7,
                "datasources": 8,
                "column_masks": 10,
                "admin_changes": 11,
                "mask_policies": 12,
                "tenant_tags": 13,
                "users": 9,
                "tenants": 1,
            })
        );
        // Absent tables are explicit zeroes, never missing keys.
        let empty = serde_json::to_value(TenantCascadeCounts::default()).unwrap();
        assert_eq!(empty["audit_logs"], 0);
        assert!(empty.get("tool_usage_daily").is_some());
    }
}
