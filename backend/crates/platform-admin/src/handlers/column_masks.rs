//! Column-mask management (`/api/v1/datasources/{id}/column-masks`, §25.3).

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, TenantContext};
use platform_storage::MaskStrategy;
use serde_json::Value;

use crate::dto::{
    ColumnMaskDto, ColumnMaskListDto, ColumnMaskPreviewDto, ColumnMaskPreviewRequest,
    ColumnMaskUpdate,
};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

fn not_found(id: &str) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: format!("data source `{id}` not found"),
        ..ApiError::default()
    }
}

/// Tenant-scoped existence check (§25.3: cross-tenant is a 404).
async fn owned_source(state: &AdminState, ctx: &TenantContext, id: &str) -> Result<(), ApiError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(()),
        _ => Err(not_found(id)),
    }
}

/// `GET /api/v1/datasources/{id}/column-masks`
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<ColumnMaskListDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    owned_source(&state, &ctx, &id).await?;
    let masks = state.column_masks.list(&ctx.tenant_id, &id).await?;
    Ok(Json(ApiResponse::ok(ColumnMaskListDto {
        items: masks.into_iter().map(ColumnMaskDto::from).collect(),
    })))
}

/// `PUT /api/v1/datasources/{id}/column-masks` — replace the whole set.
pub async fn replace(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<ColumnMaskUpdate>,
) -> ApiResult<ColumnMaskListDto> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let masks = req.into_masks()?;
    owned_source(&state, &ctx, &id).await?;
    state
        .column_masks
        .replace(&ctx.tenant_id, &id, &masks)
        .await?;
    let masks = state.column_masks.list(&ctx.tenant_id, &id).await?;
    Ok(Json(ApiResponse::ok(ColumnMaskListDto {
        items: masks.into_iter().map(ColumnMaskDto::from).collect(),
    })))
}

/// Longest sample the preview accepts (§25.8).
const MAX_PREVIEW_VALUE: usize = 256;

/// `POST /api/v1/datasources/{id}/column-masks/preview` — what §25.2 does to **one**
/// value (§25.8).
///
/// Deliberately a pure function of `(strategy, value)`: it does not connect to the
/// data source, does not read rows and writes nothing — so previewing a policy can
/// never leak a value the caller could not already see. `strategy` is optional so
/// the console can preview a policy **before** saving it.
pub async fn preview(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<ColumnMaskPreviewRequest>,
) -> ApiResult<ColumnMaskPreviewDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    owned_source(&state, &ctx, &id).await?;

    let column = req.column.trim();
    if column.is_empty() {
        return Err(ApiError::bad_request("`column` must not be empty"));
    }
    if req.value.chars().count() > MAX_PREVIEW_VALUE {
        return Err(ApiError::bad_request(format!(
            "`value` must be at most {MAX_PREVIEW_VALUE} characters"
        )));
    }

    let normalised = column.to_ascii_lowercase();
    let strategy = match req.strategy.as_deref() {
        Some(raw) => MaskStrategy::parse(raw.trim())
            .ok_or_else(|| ApiError::bad_request(format!("unknown mask strategy `{raw}`")))?,
        None => {
            let masks = state.column_masks.list(&ctx.tenant_id, &id).await?;
            masks
                .iter()
                .find(|mask| mask.column == normalised)
                .map(|mask| mask.strategy)
                .ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "column `{column}` has no mask; pass `strategy` to preview one"
                    ))
                })?
        }
    };

    // Same function the dispatch exit path calls — a preview that disagreed with
    // enforcement would be worse than no preview at all (§25.8).
    let masked = platform_gateway::masking::mask_value(&Value::String(req.value), strategy);

    Ok(Json(ApiResponse::ok(ColumnMaskPreviewDto {
        column: normalised,
        strategy: strategy.as_str().to_string(),
        masked,
    })))
}
