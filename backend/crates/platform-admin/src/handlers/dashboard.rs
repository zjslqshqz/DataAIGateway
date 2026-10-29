//! Dashboard statistics (`/api/v1/dashboard/summary`, interfaces §33).
//!
//! Replaces the browser-side arithmetic that used to slice the audit feed to 500
//! rows: past that ceiling the trend and the average latency were silently wrong.
//! One source of truth (`audit_logs`), one aggregate query per request.

use axum::extract::{Extension, Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use platform_core::{Permission, TenantContext};

use crate::dto::{DashboardDayDto, DashboardQuery, DashboardSummaryDto};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Widest window the endpoint accepts (§33.1), same bound as §24 / §29.
const MAX_DAYS: u32 = 90;

/// Round-half-up mean, 0 when there is no sample.
fn mean(sum: i64, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    ((sum as f64) / (count as f64)).round() as i64
}

/// `GET /api/v1/dashboard/summary?days=<1..=90>` (§33.2).
pub async fn summary(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<DashboardQuery>,
) -> ApiResult<DashboardSummaryDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    let days = params.days.unwrap_or(7);
    if days == 0 || days > MAX_DAYS {
        return Err(ApiError::bad_request("`days` must be between 1 and 90"));
    }

    let to = Utc::now().date_naive();
    let from = to - Duration::days(i64::from(days) - 1);
    let rows = state.audit.daily_summary(&ctx.tenant_id, from, to).await?;

    // Days without rows are "no calls", not "unknown": fill them so the chart
    // has a constant length (§33.2).
    let mut by_day = Vec::with_capacity(days as usize);
    let mut cursor = from;
    let mut total_calls = 0;
    let mut failed_calls = 0;
    let mut duration_sum = 0;
    let mut duration_count = 0;
    while cursor <= to {
        let row = rows.iter().find(|row| row.day == cursor);
        let calls = row.map_or(0, |row| row.calls);
        let failed = row.map_or(0, |row| row.failed);
        let day_sum = row.map_or(0, |row| row.duration_sum);
        let day_count = row.map_or(0, |row| row.duration_count);

        total_calls += calls;
        failed_calls += failed;
        duration_sum += day_sum;
        duration_count += day_count;

        by_day.push(DashboardDayDto {
            date: cursor.to_string(),
            calls,
            failed,
            avg_duration_ms: mean(day_sum, day_count),
        });
        cursor += Duration::days(1);
    }

    let today_calls = by_day.last().map_or(0, |day| day.calls);

    Ok(Json(ApiResponse::ok(DashboardSummaryDto {
        days,
        from: from.to_string(),
        to: to.to_string(),
        today_calls,
        total_calls,
        failed_calls,
        avg_duration_ms: mean(duration_sum, duration_count),
        by_day,
    })))
}
