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
