//! Per-column masking policies (interfaces.md §25).
//!
//! Policies are keyed by `(tenant, data source, column name)` — deliberately not
//! by table, because result sets only carry column names (aliases, joins and
//! subqueries lose the table provenance).

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use sqlx::PgPool;

/// How a value is replaced before it leaves the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskStrategy {
    /// Whole value becomes `"***"`.
    Full,
    /// Long strings keep 2 leading + 2 trailing characters; short ones are full.
    Partial,
    /// Value becomes JSON `null`.
    Null,
}

impl MaskStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            MaskStrategy::Full => "full",
            MaskStrategy::Partial => "partial",
            MaskStrategy::Null => "null",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "full" => Some(MaskStrategy::Full),
            "partial" => Some(MaskStrategy::Partial),
            "null" => Some(MaskStrategy::Null),
            _ => None,
        }
    }
}

/// One stored policy row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnMask {
    pub column: String,
    pub strategy: MaskStrategy,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Reads and replaces the mask set of one data source.
#[derive(Clone)]
pub struct ColumnMaskRepo {
    pool: PgPool,
}

impl ColumnMaskRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Effective mask set for dispatch (§37.3): policy rules first, then
    /// source-level rows, with the latter winning on the same column.
    pub async fn effective_list(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Vec<ColumnMask>, PlatformError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT column_name, strategy FROM ( \
               SELECT r.column_name, r.strategy, 0 AS priority \
               FROM datasources d \
               JOIN mask_policy_rules r ON r.policy_id = d.mask_policy_id \
               WHERE d.tenant_id = $1 AND d.id = $2 \
               UNION ALL \
               SELECT column_name, strategy, 1 AS priority \
               FROM column_masks WHERE tenant_id = $1 AND datasource_id = $2 \
             ) merged ORDER BY column_name, priority",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .fetch_all(&self.pool)
        .await?;
        let mut merged = std::collections::BTreeMap::new();
        for (column, strategy) in rows {
            if let Some(strategy) = MaskStrategy::parse(&strategy) {
                merged.insert(column, strategy);
            }
        }
        Ok(merged
            .into_iter()
            .map(|(column, strategy)| ColumnMask {
                column,
                strategy,
                updated_at: None,
            })
            .collect())
    }

    /// All masks of one data source, ordered by column name.
    pub async fn list(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Vec<ColumnMask>, PlatformError> {
        let rows: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT column_name, strategy, updated_at FROM column_masks \
             WHERE tenant_id = $1 AND datasource_id = $2 ORDER BY column_name",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .filter_map(|(column, strategy, updated_at)| {
                MaskStrategy::parse(&strategy).map(|strategy| ColumnMask {
                    column,
                    strategy,
                    updated_at: Some(updated_at),
                })
            })
            .collect())
    }

    /// Replace the whole mask set of one data source (atomic).
    pub async fn replace(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        masks: &[ColumnMask],
    ) -> Result<(), PlatformError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM column_masks WHERE tenant_id = $1 AND datasource_id = $2")
            .bind(tenant_id)
            .bind(datasource_id)
            .execute(&mut *tx)
            .await?;
        for mask in masks {
            sqlx::query(
                "INSERT INTO column_masks (tenant_id, datasource_id, column_name, strategy) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(tenant_id)
            .bind(datasource_id)
            .bind(&mask.column)
            .bind(mask.strategy.as_str())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
