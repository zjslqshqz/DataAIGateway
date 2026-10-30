//! `tool_policies` table (interfaces.md v2 §10) — per-tool governance overrides.
//!
//! A missing row means "no override", so an unconfigured tool keeps the global
//! `config.mcp.*` defaults. The table stores the *bare* tool name; the data
//! source id is its own column.

use platform_core::{PlatformError, PolicyTable, ToolPolicy};
use sqlx::PgPool;

use crate::state_version::{StateVersionRepo, KEY_TOOL_POLICIES};

/// One persisted policy row, as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ToolPolicyRecord {
    pub tenant_id: String,
    pub datasource_id: String,
    pub tool_name: String,
    pub enabled: bool,
    pub max_rows: Option<i32>,
    pub timeout_secs: Option<i32>,
    pub max_bytes: Option<i64>,
    pub confirm_required: bool,
    pub qps: Option<i32>,
    pub daily_quota: Option<i32>,
}

impl ToolPolicyRecord {
    /// Convert to the shared [`ToolPolicy`]. Negative values (which the schema
    /// does not forbid) are treated as "not set" rather than wrapping.
    pub fn policy(&self) -> ToolPolicy {
        ToolPolicy {
            enabled: self.enabled,
            max_rows: non_negative(self.max_rows).map(|v| v as usize),
            max_bytes: non_negative_i64(self.max_bytes),
            timeout_secs: non_negative(self.timeout_secs).map(|v| v as u64),
            confirm_required: self.confirm_required,
            qps: non_negative(self.qps),
            daily_quota: non_negative_u64(self.daily_quota),
        }
    }
}

fn non_negative(value: Option<i32>) -> Option<u32> {
    value.and_then(|v| u32::try_from(v).ok())
}

fn non_negative_u64(value: Option<i32>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

fn non_negative_i64(value: Option<i64>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

/// A policy to persist (insert or overwrite).
#[derive(Debug, Clone)]
pub struct NewToolPolicy {
    pub tenant_id: String,
    pub datasource_id: String,
    pub tool_name: String,
    pub policy: ToolPolicy,
}

impl NewToolPolicy {
    pub fn new(
        tenant_id: impl Into<String>,
        datasource_id: impl Into<String>,
        tool_name: impl Into<String>,
        policy: ToolPolicy,
    ) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            datasource_id: datasource_id.into(),
            tool_name: tool_name.into(),
            policy,
        }
    }
}

#[derive(Clone)]
pub struct ToolPolicyRepo {
    pool: PgPool,
}

impl ToolPolicyRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Every policy, for loading the in-memory [`PolicyTable`] at startup.
    pub async fn list_all(&self) -> Result<Vec<ToolPolicyRecord>, PlatformError> {
        let rows = sqlx::query_as::<_, ToolPolicyRecord>(
            "SELECT tenant_id, datasource_id, tool_name, enabled, max_rows, timeout_secs, \
             max_bytes, confirm_required, qps, daily_quota FROM tool_policies",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Policies configured for one tenant + data source.
    pub async fn list_by_datasource(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Vec<ToolPolicyRecord>, PlatformError> {
        let rows = sqlx::query_as::<_, ToolPolicyRecord>(
            "SELECT tenant_id, datasource_id, tool_name, enabled, max_rows, timeout_secs, \
             max_bytes, confirm_required, qps, daily_quota FROM tool_policies \
             WHERE tenant_id = $1 AND datasource_id = $2 ORDER BY tool_name",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// One policy, if configured.
    pub async fn get(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
    ) -> Result<Option<ToolPolicyRecord>, PlatformError> {
        let row = sqlx::query_as::<_, ToolPolicyRecord>(
            "SELECT tenant_id, datasource_id, tool_name, enabled, max_rows, timeout_secs, \
             max_bytes, confirm_required, qps, daily_quota FROM tool_policies \
             WHERE tenant_id = $1 AND datasource_id = $2 AND tool_name = $3",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(tool_name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Insert or overwrite the policy for one tool.
    pub async fn upsert(&self, entry: &NewToolPolicy) -> Result<(), PlatformError> {
        let p = &entry.policy;
        // The version bump rides the same transaction as the write (dev-plan-v5
        // §4.1): a committed policy change always carries a new version.
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO tool_policies \
             (tenant_id, datasource_id, tool_name, enabled, max_rows, timeout_secs, max_bytes, \
              confirm_required, qps, daily_quota) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT (tenant_id, datasource_id, tool_name) DO UPDATE SET \
               enabled = EXCLUDED.enabled, \
               max_rows = EXCLUDED.max_rows, \
               timeout_secs = EXCLUDED.timeout_secs, \
               max_bytes = EXCLUDED.max_bytes, \
               confirm_required = EXCLUDED.confirm_required, \
               qps = EXCLUDED.qps, \
               daily_quota = EXCLUDED.daily_quota, \
               updated_at = NOW()",
        )
        .bind(&entry.tenant_id)
        .bind(&entry.datasource_id)
        .bind(&entry.tool_name)
        .bind(p.enabled)
        .bind(p.max_rows.map(|v| v as i32))
        .bind(p.timeout_secs.map(|v| v as i32))
        .bind(p.max_bytes.map(|v| v as i64))
        .bind(p.confirm_required)
        .bind(p.qps.map(|v| v as i32))
        .bind(p.daily_quota.map(|v| v as i32))
        .execute(&mut *tx)
        .await?;
        StateVersionRepo::bump_in_tx(&mut tx, KEY_TOOL_POLICIES).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Delete one policy row. `false` means there was nothing to delete.
    ///
    /// Used by the admin-change rollback (§22.7): a policy created out of nothing
    /// is undone by removing the row, which restores the §10 "no override" default.
    pub async fn delete(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
    ) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "DELETE FROM tool_policies \
             WHERE tenant_id = $1 AND datasource_id = $2 AND tool_name = $3",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(tool_name)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 1 {
            StateVersionRepo::bump_in_tx(&mut tx, KEY_TOOL_POLICIES).await?;
        }
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    /// Load every policy into a [`PolicyTable`] for [`PolicyStore::replace`].
    ///
    /// [`PolicyStore::replace`]: platform_core::PolicyStore::replace
    pub async fn load_table(&self) -> Result<PolicyTable, PlatformError> {
        let mut table = PolicyTable::new();
        for record in self.list_all().await? {
            let policy = record.policy();
            table.insert(
                record.tenant_id,
                record.datasource_id,
                record.tool_name,
                policy,
            );
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_converts_to_policy() {
        let record = ToolPolicyRecord {
            tenant_id: "t1".into(),
            datasource_id: "prod-pg".into(),
            tool_name: "execute_query".into(),
            enabled: false,
            max_rows: Some(50),
            timeout_secs: Some(3),
            max_bytes: Some(1024),
            confirm_required: true,
            qps: Some(2),
            daily_quota: Some(1000),
        };
        let policy = record.policy();
        assert!(!policy.enabled);
        assert_eq!(policy.max_rows, Some(50));
        assert_eq!(policy.timeout_secs, Some(3));
        assert_eq!(policy.max_bytes, Some(1024));
        assert!(policy.confirm_required);
        assert_eq!(policy.qps, Some(2));
        assert_eq!(policy.daily_quota, Some(1000));
    }

    #[test]
    fn negative_values_are_treated_as_unset() {
        let record = ToolPolicyRecord {
            tenant_id: "t1".into(),
            datasource_id: "ds".into(),
            tool_name: "list_tables".into(),
            enabled: true,
            max_rows: Some(-1),
            timeout_secs: Some(-5),
            max_bytes: Some(-9),
            confirm_required: false,
            qps: Some(-2),
            daily_quota: Some(-1),
        };
        let policy = record.policy();
        assert_eq!(policy.max_rows, None);
        assert_eq!(policy.timeout_secs, None);
        assert_eq!(policy.max_bytes, None);
        assert_eq!(policy.qps, None);
        assert_eq!(policy.daily_quota, None);
    }
}
