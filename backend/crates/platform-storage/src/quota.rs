//! Daily call-quota counters (interfaces.md v2 §10.2).
//!
//! One row per `(tenant, data source, tool, day)`; the day is part of the key,
//! so a new UTC day is a fresh row and the count resets naturally — no
//! scheduled job. [`QuotaRepo`] implements the [`QuotaSink`] the gateway
//! enforces through, so the gateway never has to depend on this crate.

use async_trait::async_trait;
use chrono::NaiveDate;
use platform_core::{PlatformError, QuotaSink};
use sqlx::PgPool;

/// Reads and advances the per-tool daily counters.
#[derive(Clone)]
pub struct QuotaRepo {
    pool: PgPool,
}

impl QuotaRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl QuotaSink for QuotaRepo {
    async fn used(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
        day: NaiveDate,
    ) -> Result<u64, PlatformError> {
        let count: Option<i64> = sqlx::query_scalar(
            "SELECT \"count\" FROM tool_usage_daily \
             WHERE tenant_id = $1 AND datasource_id = $2 AND tool_name = $3 AND \"day\" = $4",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(tool_name)
        .bind(day)
        .fetch_optional(&self.pool)
        .await?;
        Ok(count.unwrap_or(0).max(0) as u64)
    }

    async fn bump(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
        day: NaiveDate,
    ) -> Result<u64, PlatformError> {
        // Single atomic upsert: concurrent callers can never lose an increment.
        let count: i64 = sqlx::query_scalar(
            "INSERT INTO tool_usage_daily (tenant_id, datasource_id, tool_name, \"day\", \"count\") \
             VALUES ($1, $2, $3, $4, 1) \
             ON CONFLICT (tenant_id, datasource_id, tool_name, \"day\") DO UPDATE SET \
               \"count\" = tool_usage_daily.\"count\" + 1 \
             RETURNING \"count\"",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(tool_name)
        .bind(day)
        .fetch_one(&self.pool)
        .await?;
        Ok(count.max(0) as u64)
    }
}

/// One `(name, calls)` row of a usage breakdown (§24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBucket {
    pub name: String,
    pub calls: u64,
}

/// Tenant-scoped usage aggregate over a closed UTC date range (§24.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageSummary {
    pub total: u64,
    pub by_day: Vec<UsageBucket>,
    pub by_tool: Vec<UsageBucket>,
    pub by_datasource: Vec<UsageBucket>,
}

impl QuotaRepo {
    /// Aggregate `tool_usage_daily` for one tenant over `[from, to]` (§24.1).
    ///
    /// `limit` caps the two top lists (the day series is always complete for the
    /// range). The tenant filter is part of every statement: there is no
    /// cross-tenant view.
    pub async fn summary(
        &self,
        tenant_id: &str,
        from: NaiveDate,
        to: NaiveDate,
        limit: i64,
    ) -> Result<UsageSummary, PlatformError> {
        let total: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(\"count\"), 0)::BIGINT FROM tool_usage_daily WHERE tenant_id = $1 AND \"day\" BETWEEN $2 AND $3",
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .fetch_one(&self.pool)
        .await?;

        let days: Vec<(String, i64)> = sqlx::query_as(
            "SELECT \"day\"::TEXT, SUM(\"count\")::BIGINT FROM tool_usage_daily WHERE tenant_id = $1 AND \"day\" BETWEEN $2 AND $3 GROUP BY \"day\" ORDER BY \"day\"",
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .fetch_all(&self.pool)
        .await?;

        let tools: Vec<(String, i64)> = sqlx::query_as(
            "SELECT tool_name, SUM(\"count\")::BIGINT FROM tool_usage_daily WHERE tenant_id = $1 AND \"day\" BETWEEN $2 AND $3 GROUP BY tool_name ORDER BY SUM(\"count\") DESC, tool_name ASC LIMIT $4",
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let sources: Vec<(String, i64)> = sqlx::query_as(
            "SELECT datasource_id, SUM(\"count\")::BIGINT FROM tool_usage_daily WHERE tenant_id = $1 AND \"day\" BETWEEN $2 AND $3 GROUP BY datasource_id ORDER BY SUM(\"count\") DESC, datasource_id ASC LIMIT $4",
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let bucket = |(name, calls): (String, i64)| UsageBucket {
            name,
            calls: calls.max(0) as u64,
        };
        Ok(UsageSummary {
            total: total.max(0) as u64,
            by_day: days.into_iter().map(bucket).collect(),
            by_tool: tools.into_iter().map(bucket).collect(),
            by_datasource: sources.into_iter().map(bucket).collect(),
        })
    }
}
