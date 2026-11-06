//! Tenant tag registry (`/api/v1/tags`, `docs/interfaces.md` §36.2).

use axum::extract::Extension;
use axum::extract::{Path, Query, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::{TagDeleteOutcome, TagRenameOutcome};
use serde_json::{json, Value};

use crate::dto::{normalize_tags, DeleteTagQuery, RenameTagRequest, TagDto, TagListDto};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// `GET /api/v1/tags` — registered tags with reference counts.
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<TagListDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let items = state
        .tags()
        .list(&ctx.tenant_id)
        .await?
        .into_iter()
        .map(|tag| TagDto {
            name: tag.name,
            datasource_count: tag.datasource_count,
        })
        .collect();
    Ok(Json(ApiResponse::ok(TagListDto { items })))
}

/// `PUT /api/v1/tags/{name}` — rename across the registry and every source.
pub async fn rename(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<RenameTagRequest>,
) -> ApiResult<TagDto> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let from = normalize_tags(std::slice::from_ref(&name))?
        .into_iter()
        .next()
        .unwrap_or_default();
    let to = normalize_tags(&[req.new_name])?
        .into_iter()
        .next()
        .unwrap_or_default();

    match state.tags().rename(&ctx.tenant_id, &from, &to).await? {
        TagRenameOutcome::Renamed => {
            let count = state
                .tags()
                .list(&ctx.tenant_id)
                .await?
                .into_iter()
                .find(|tag| tag.name == to)
                .map(|tag| tag.datasource_count)
                .unwrap_or(0);
            Ok(Json(ApiResponse::ok(TagDto {
                name: to,
                datasource_count: count,
            })))
        }
        TagRenameOutcome::NotFound => Err(ApiError::not_found(format!("tag `{from}` not found"))),
        TagRenameOutcome::TargetExists => {
            Err(PlatformError::Conflict(format!("tag `{to}` already exists")).into())
        }
    }
}

/// `DELETE /api/v1/tags/{name}` — 409 while in use unless `force=true`.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Query(q): Query<DeleteTagQuery>,
) -> ApiResult<Value> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let tag = normalize_tags(&[name])?
        .into_iter()
        .next()
        .unwrap_or_default();
    match state.tags().delete(&ctx.tenant_id, &tag, q.force).await? {
        TagDeleteOutcome::Deleted(removed_from) => Ok(Json(ApiResponse::ok(
            json!({ "removed_from": removed_from }),
        ))),
        TagDeleteOutcome::NotFound => Err(ApiError::not_found(format!("tag `{tag}` not found"))),
        TagDeleteOutcome::InUse(in_use) => Err(PlatformError::Conflict(format!(
            "tag `{tag}` is used by {in_use} data source(s); retry with force=true"
        ))
        .into()),
    }
}
