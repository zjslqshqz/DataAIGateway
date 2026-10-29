//! Column-mask management (`/api/v1/datasources/{id}/column-masks`, §25.3).

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, TenantContext};

use crate::dto::{ColumnMaskDto, ColumnMaskListDto, ColumnMaskUpdate};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

fn not_found(id: &str) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: format!("data source `{id}` not found"),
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
