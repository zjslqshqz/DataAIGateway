//! Named mask policy sets bound to data sources (interfaces.md §37).
//!
//! A policy is a reusable set of `(column, strategy)` rules. Binding is a
//! reference: editing a policy immediately changes every bound data source,
//! while the source-level `column_masks` rows still win on conflicts (§37.3).

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use sqlx::PgPool;

use crate::column_mask::{ColumnMask, MaskStrategy};

/// One policy with its full rule set.
#[derive(Debug, Clone)]
pub struct MaskPolicy {
    pub id: String,
    pub name: String,
    pub rules: Vec<ColumnMask>,
    pub updated_at: DateTime<Utc>,
}

/// List row: no rules, just how many there are.
#[derive(Debug, Clone)]
pub struct MaskPolicySummary {
    pub id: String,
    pub name: String,
    pub rule_count: i64,
    pub updated_at: DateTime<Utc>,
}

/// Outcome of deleting a policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePolicyOutcome {
    Deleted,
    NotFound,
    /// Still bound to this many data sources (§37.2).
    Bound(i64),
}

#[derive(Clone)]
pub struct MaskPolicyRepo {
    pool: PgPool,
}

impl MaskPolicyRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self, tenant_id: &str) -> Result<Vec<MaskPolicySummary>, PlatformError> {
        let rows: Vec<(String, String, DateTime<Utc>, i64)> = sqlx::query_as(
            "SELECT p.id, p.name, p.updated_at, COUNT(r.column_name)::BIGINT \
             FROM mask_policies p \
             LEFT JOIN mask_policy_rules r ON r.policy_id = p.id \
             WHERE p.tenant_id = $1 \
             GROUP BY p.id, p.name, p.updated_at ORDER BY p.name",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, updated_at, rule_count)| MaskPolicySummary {
                id,
                name,
                rule_count,
                updated_at,
            })
            .collect())
    }

    pub async fn get(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<MaskPolicy>, PlatformError> {
        let row: Option<(String, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, name, updated_at FROM mask_policies WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((id, name, updated_at)) = row else {
            return Ok(None);
        };
        let rules: Vec<(String, String)> = sqlx::query_as(
            "SELECT column_name, strategy FROM mask_policy_rules \
             WHERE policy_id = $1 ORDER BY column_name",
        )
        .bind(&id)
        .fetch_all(&self.pool)
        .await?;
        let rules = rules
            .into_iter()
            .filter_map(|(column, strategy)| {
                MaskStrategy::parse(&strategy).map(|strategy| ColumnMask {
                    column,
                    strategy,
                    updated_at: None,
                })
            })
            .collect();
        Ok(Some(MaskPolicy {
            id,
            name,
            rules,
            updated_at,
        }))
    }

    /// Create a policy. The caller has already validated `name` / `rules`.
    pub async fn create(
        &self,
        tenant_id: &str,
        name: &str,
        rules: &[ColumnMask],
    ) -> Result<MaskPolicy, PlatformError> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO mask_policies (id, tenant_id, name) VALUES ($1, $2, $3)")
            .bind(&id)
            .bind(tenant_id)
            .bind(name)
            .execute(&mut *tx)
            .await
            .map_err(map_unique)?;
        for rule in rules {
            sqlx::query(
                "INSERT INTO mask_policy_rules (policy_id, column_name, strategy) \
                 VALUES ($1, $2, $3)",
            )
            .bind(&id)
            .bind(&rule.column)
            .bind(rule.strategy.as_str())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.get(tenant_id, &id)
            .await?
            .ok_or_else(|| PlatformError::Internal("created mask policy disappeared".into()))
    }

    /// Full replacement of name + rules. `None` when the policy does not exist
    /// in this tenant.
    pub async fn update(
        &self,
        tenant_id: &str,
        id: &str,
        name: &str,
        rules: &[ColumnMask],
    ) -> Result<Option<MaskPolicy>, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE mask_policies SET name = $3, updated_at = NOW() \
             WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .map_err(map_unique)?;
        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(None);
        }
        sqlx::query("DELETE FROM mask_policy_rules WHERE policy_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for rule in rules {
            sqlx::query(
                "INSERT INTO mask_policy_rules (policy_id, column_name, strategy) \
                 VALUES ($1, $2, $3)",
            )
            .bind(id)
            .bind(&rule.column)
            .bind(rule.strategy.as_str())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.get(tenant_id, id).await
    }

    pub async fn delete(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<DeletePolicyOutcome, PlatformError> {
        let (bound,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*)::BIGINT FROM datasources WHERE tenant_id = $1 AND mask_policy_id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        if bound > 0 {
            return Ok(DeletePolicyOutcome::Bound(bound));
        }
        let res = sqlx::query("DELETE FROM mask_policies WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(if res.rows_affected() > 0 {
            DeletePolicyOutcome::Deleted
        } else {
            DeletePolicyOutcome::NotFound
        })
    }

    /// Bind (or unbind with `None`). `Ok(false)` = unknown data source or a
    /// policy outside this tenant; both are a 404 at the API layer.
    pub async fn bind(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        policy_id: Option<&str>,
    ) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;
        if let Some(policy_id) = policy_id {
            let owned: Option<(i32,)> =
                sqlx::query_as("SELECT 1 FROM mask_policies WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant_id)
                    .bind(policy_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if owned.is_none() {
                tx.rollback().await?;
                return Ok(false);
            }
        }
        let res = sqlx::query(
            "UPDATE datasources SET mask_policy_id = $3, updated_at = NOW() \
             WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(policy_id)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Current binding of one data source, if any.
    pub async fn binding(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<String>, PlatformError> {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT mask_policy_id FROM datasources WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|(policy,)| policy))
    }
}

/// Map a unique-name violation to a 409 instead of a generic 500.
fn map_unique(err: sqlx::Error) -> PlatformError {
    if let sqlx::Error::Database(db) = &err {
        if db.code().as_deref() == Some("23505") {
            return PlatformError::Conflict("mask policy name already exists".into());
        }
    }
    err.into()
}
