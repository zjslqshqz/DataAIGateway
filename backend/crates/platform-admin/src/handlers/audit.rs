//! Audit-log handlers (`/api/v1/audit/logs` + CSV export).

use axum::extract::{Extension, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::Json;
use platform_core::{Permission, TenantContext};
use platform_storage::{AuditLog, AuditQuery, AuditSort};

use crate::csv::render_audit_csv;
use crate::dto::{normalize_paging, parse_sort, AuditQueryParams};
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::state::AdminState;

/// Rows pulled by the CSV export in one shot (export ignores pagination).
const EXPORT_LIMIT: i64 = 100_000;

/// `GET /api/v1/audit/logs` — paginated, filtered by time range / tool / status.
pub async fn query(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<AuditQueryParams>,
) -> ApiResult<PageResult<AuditLog>> {
    state.authorize(&ctx, Permission::AuditRead)?;
    let (page, page_size, offset) = normalize_paging(params.page, params.page_size);

    let filter = build_filter(&ctx, &params, i64::from(page_size), offset)?;
    let result = state.audit.query(&filter).await?;

    Ok(Json(ApiResponse::ok(PageResult::new(
        result.items,
        result.total as u64,
        page,
        page_size,
    ))))
}

/// `GET /api/v1/audit/logs/export` — the same filter as `query`, rendered as a
/// `text/csv` attachment rather than the JSON envelope.
pub async fn export(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<AuditQueryParams>,
) -> Result<Response, ApiError> {
    state.authorize(&ctx, Permission::AuditRead)?;

    let filter = build_filter(&ctx, &params, EXPORT_LIMIT, 0)?;
    let result = state.audit.query(&filter).await?;

    let body = render_audit_csv(&result.items);
    let headers = [
        (CONTENT_TYPE, "text/csv; charset=utf-8"),
        (
            CONTENT_DISPOSITION,
            "attachment; filename=\"audit-logs.csv\"",
        ),
    ];
    Ok((headers, body).into_response())
}

/// Translate the query string into a storage [`AuditQuery`], always scoped to
/// the caller's tenant.
fn build_filter(
    ctx: &TenantContext,
    params: &AuditQueryParams,
    limit: i64,
    offset: i64,
) -> Result<AuditQuery, ApiError> {
    let mut filter = AuditQuery::for_tenant(&ctx.tenant_id);
    filter.from = params.from;
    filter.to = params.to;
    filter.tool_name = params.tool.clone();
    filter.status = params.status.clone();
    filter.datasource_id = params.datasource_id.clone();
    filter.sort = parse_sort(
        params.sort_by.as_deref(),
        params.order.as_deref(),
        AuditSort::WHITELIST,
    )?;
    filter.limit = limit;
    filter.offset = offset;
    Ok(filter)
}
