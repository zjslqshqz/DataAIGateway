//! Platform-level cross-tenant overview (`/api/v1/platform/*`, interfaces §29).
//!
//! The **only** cross-tenant read surface in the admin API, and therefore the
//! only place that may aggregate over more than one tenant. It returns counts;
//! the detail read that would make support work easier is deliberately out of
//! scope (§29.3) because it needs a per-handler "target tenant" rule — the shape
//! P0-1 removed.

use axum::extract::{Extension, Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use platform_core::TenantContext;
use platform_storage::NewAdminChange;
use serde_json::json;

use crate::dto::{normalize_paging, TenantOverviewDto, TenantOverviewPage, TenantOverviewQuery};
use crate::handlers::admin_changes::record_change;
use crate::handlers::tenants::authorize_operator;
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::state::AdminState;

/// Action every successful read is recorded under (§29.4).
pub const OVERVIEW_ACTION: &str = "platform.tenant_overview";

/// Widest window the endpoint accepts — same bound as the tenant-scoped usage
/// view (§24.1), so the two "calls" numbers can never disagree on definition.
const MAX_DAYS: u32 = 90;

/// `GET /api/v1/platform/tenants/overview` — per-tenant counts (§29.2).
pub async fn tenants_overview(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<TenantOverviewQuery>,
) -> ApiResult<TenantOverviewPage> {
    authorize_operator(&state, &ctx)?;

    let days = params.days.unwrap_or(7);
    if days == 0 || days > MAX_DAYS {
        return Err(ApiError::bad_request("`days` must be between 1 and 90"));
    }
    let (page, page_size, offset) = normalize_paging(params.page, params.page_size);

    let to = Utc::now().date_naive();
    let from = to - Duration::days(i64::from(days) - 1);
    let rows = state
        .tenants
        .overview_page(from, to, i64::from(page_size), offset)
        .await?;

    // Recorded **after** the read: the row answers "who looked", not "who
    // tried" (§29.4), and a failed query leaves no misleading entry behind.
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), OVERVIEW_ACTION)
            .with_actor(ctx.user_id.clone())
            .with_after(json!({ "days": days, "scope": "all" })),
    )
    .await;

    let items = rows
        .items
        .into_iter()
        .map(TenantOverviewDto::from)
        .collect();
    Ok(Json(ApiResponse::ok(TenantOverviewPage::new(
        days,
        from,
        to,
        PageResult::new(
            items,
            u64::try_from(rows.total).unwrap_or(0),
            page,
            page_size,
        ),
    ))))
}
