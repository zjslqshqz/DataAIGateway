//! Mask-policy sets and data-source bindings (`interfaces.md` §37).

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::DeletePolicyOutcome;

use crate::dto::{
    BindMaskPolicyRequest, MaskPolicyBindingDto, MaskPolicyDto, MaskPolicyListDto,
    MaskPolicySummaryDto, MaskPolicyUpsert,
};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

fn policy_not_found(id: &str) -> ApiError {
    ApiError::not_found(format!("mask policy `{id}` not found"))
}

fn source_not_found(id: &str) -> ApiError {
    ApiError::not_found(format!("data source `{id}` not found"))
}

async fn owned_source(state: &AdminState, ctx: &TenantContext, id: &str) -> Result<(), ApiError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(()),
        _ => Err(source_not_found(id)),
    }
}

/// `GET /api/v1/mask-policies` — policy summaries (rule counts only).
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<MaskPolicyListDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let items = state
        .mask_policies()
        .list(&ctx.tenant_id)
        .await?
        .into_iter()
        .map(|policy| MaskPolicySummaryDto {
            id: policy.id,
            name: policy.name,
            rule_count: policy.rule_count,
            updated_at: policy.updated_at,
        })
        .collect();
    Ok(Json(ApiResponse::ok(MaskPolicyListDto { items })))
}

/// `GET /api/v1/mask-policies/{id}`
pub async fn get(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<MaskPolicyDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let policy = state
        .mask_policies()
        .get(&ctx.tenant_id, &id)
        .await?
        .ok_or_else(|| policy_not_found(&id))?;
    Ok(Json(ApiResponse::ok(MaskPolicyDto::from(policy))))
}

/// `POST /api/v1/mask-policies`
pub async fn create(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<MaskPolicyUpsert>,
) -> Result<(StatusCode, Json<ApiResponse<MaskPolicyDto>>), ApiError> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let (name, rules) = req.into_parts()?;
    let policy = state
        .mask_policies()
        .create(&ctx.tenant_id, &name, &rules)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(MaskPolicyDto::from(policy))),
    ))
}

/// `PUT /api/v1/mask-policies/{id}` — replace name + rules; takes effect on the
/// next tool call for every bound source (§37.1).
pub async fn update(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<MaskPolicyUpsert>,
) -> ApiResult<MaskPolicyDto> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let (name, rules) = req.into_parts()?;
    let policy = state
        .mask_policies()
        .update(&ctx.tenant_id, &id, &name, &rules)
        .await?
        .ok_or_else(|| policy_not_found(&id))?;
    Ok(Json(ApiResponse::ok(MaskPolicyDto::from(policy))))
}

/// `DELETE /api/v1/mask-policies/{id}` — 409 while bound.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    match state.mask_policies().delete(&ctx.tenant_id, &id).await? {
        DeletePolicyOutcome::Deleted => Ok(Json(ApiResponse::ok(()))),
        DeletePolicyOutcome::NotFound => Err(policy_not_found(&id)),
        DeletePolicyOutcome::Bound(bound) => Err(PlatformError::Conflict(format!(
            "mask policy `{id}` is bound to {bound} data source(s); unbind it first"
        ))
        .into()),
    }
}

/// `GET /api/v1/datasources/{id}/mask-policy`
pub async fn get_binding(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<MaskPolicyBindingDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    owned_source(&state, &ctx, &id).await?;
    let policy_id = state.mask_policies().binding(&ctx.tenant_id, &id).await?;
    Ok(Json(ApiResponse::ok(MaskPolicyBindingDto { policy_id })))
}

/// `PUT /api/v1/datasources/{id}/mask-policy` — bind or unbind (`null`).
pub async fn bind(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<BindMaskPolicyRequest>,
) -> ApiResult<MaskPolicyBindingDto> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    owned_source(&state, &ctx, &id).await?;
    let ok = state
        .mask_policies()
        .bind(&ctx.tenant_id, &id, req.policy_id.as_deref())
        .await?;
    if !ok {
        return Err(policy_not_found(req.policy_id.as_deref().unwrap_or("")));
    }
    let policy_id = state.mask_policies().binding(&ctx.tenant_id, &id).await?;
    Ok(Json(ApiResponse::ok(MaskPolicyBindingDto { policy_id })))
}
