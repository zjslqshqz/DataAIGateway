//! Usage visibility (`/api/v1/usage`, interfaces §24).
//!
//! Reads the same `tool_usage_daily` counters the quota governor writes, so the
//! console and the limiter can never disagree about what "today" means.

use axum::extract::{Extension, Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use platform_core::{Permission, TenantContext};

use crate::dto::{UsageQuery, UsageSummaryDto};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Widest window the endpoint accepts (§24.1).
const MAX_DAYS: u32 = 90;
/// Rows returned per "top" list (§24.1).
const TOP_N: i64 = 20;

/// `GET /api/v1/usage?days=<1..=90>` — tenant-scoped usage aggregate.
pub async fn summary(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<UsageQuery>,
) -> ApiResult<UsageSummaryDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    let days = params.days.unwrap_or(7);
    if days == 0 || days > MAX_DAYS {
        return Err(ApiError::bad_request("`days` must be between 1 and 90"));
    }

    let to = Utc::now().date_naive();
    let from = to - Duration::days(i64::from(days) - 1);
    let summary = state.quota.summary(&ctx.tenant_id, from, to, TOP_N).await?;

    Ok(Json(ApiResponse::ok(UsageSummaryDto::new(
        days, from, to, summary,
    ))))
}
