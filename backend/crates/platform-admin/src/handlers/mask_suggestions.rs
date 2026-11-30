//! Rule-based mask suggestions (interfaces.md §55).
//!
//! `suggest` is strictly read-only: it scans metadata and returns advice.
//! `apply` is the only path that writes, and it merges selected columns into the
//! source-local `column_masks` set (never a shared policy).

use std::collections::BTreeMap;

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::{ColumnMask, DataSourceRecord, MaskStrategy};

use crate::dto::{
    normalize_mask_entries, ColumnMaskDto, ColumnMaskListDto, MaskSuggestionApplyRequest,
    MaskSuggestionDto, MaskSuggestionOccurrenceDto, MaskSuggestionQuery, MaskSuggestionsDto,
};
use crate::handlers::admin_changes::record_change;
use crate::handlers::datasource_docs::{collect_metadata, normalize_filter};
use crate::mask_suggestions::build_suggestions;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;
use platform_storage::NewAdminChange;
use serde_json::json;

const MAX_SCHEMAS: usize = crate::handlers::datasource_docs::MAX_SCHEMAS;
const MAX_TABLES: usize = crate::handlers::datasource_docs::MAX_TABLES;

/// `POST /api/v1/datasources/{id}/mask-suggestions` — read-only.
pub async fn suggest(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    body: Option<Json<MaskSuggestionQuery>>,
) -> ApiResult<MaskSuggestionsDto> {
    ensure_read(&state, &ctx, &id).await?;
    let req = body.map(|Json(req)| req).unwrap_or_default();
    let schemas = normalize_filter(req.schemas, MAX_SCHEMAS, "schemas")?;
    let tables = normalize_filter(req.tables, MAX_TABLES, "tables")?;

    let handle = state
        .registry
        .get_for_tenant(&ctx.tenant_id, &id)
        .ok_or_else(|| PlatformError::Internal("data source pool is not ready".into()))?;
    let (metadata, scope_truncated) =
        collect_metadata(handle.adapter().as_ref(), &schemas, &tables).await?;
    if metadata.is_empty() {
        return Err(ApiError::bad_request("no tables matched"));
    }

    let current = state
        .column_masks
        .effective_list(&ctx.tenant_id, &id)
        .await?;
    let (suggestions, truncated) = build_suggestions(&metadata, &current);
    Ok(Json(ApiResponse::ok(MaskSuggestionsDto {
        items: suggestions
            .into_iter()
            .map(|suggestion| MaskSuggestionDto {
                column: suggestion.column,
                occurrences: suggestion
                    .occurrences
                    .into_iter()
                    .map(|occurrence| MaskSuggestionOccurrenceDto {
                        schema: occurrence.schema,
                        table: occurrence.table,
                        data_type: occurrence.data_type,
                        comment: occurrence.comment,
                    })
                    .collect(),
                suggested_strategy: suggestion.suggested_strategy.as_str().to_string(),
                current_strategy: suggestion
                    .current_strategy
                    .map(|strategy| strategy.as_str().to_string()),
                confidence: suggestion.confidence.to_string(),
                source: "rule".into(),
                reason: suggestion.reason,
                conflict: suggestion.conflict,
            })
            .collect(),
        truncated: truncated || scope_truncated,
    })))
}

/// `POST /api/v1/datasources/{id}/mask-suggestions/apply` — merge selected rows.
pub async fn apply(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<MaskSuggestionApplyRequest>,
) -> ApiResult<ColumnMaskListDto> {
    ensure_write(&state, &ctx, &id).await?;
    let selected = normalize_mask_entries(req.items)?;
    if selected.is_empty() {
        return Err(ApiError::bad_request("`items` must not be empty"));
    }

    let existing = state.column_masks.list(&ctx.tenant_id, &id).await?;
    let mut merged: BTreeMap<String, MaskStrategy> = existing
        .into_iter()
        .map(|mask| (mask.column, mask.strategy))
        .collect();
    for mask in &selected {
        merged.insert(mask.column.clone(), mask.strategy);
    }
    let masks: Vec<ColumnMask> = merged
        .into_iter()
        .map(|(column, strategy)| ColumnMask {
            column,
            strategy,
            updated_at: None,
        })
        .collect();
    state
        .column_masks
        .replace(&ctx.tenant_id, &id, &masks)
        .await?;

    record_change(
        &state,
        NewAdminChange::new(
            &ctx.tenant_id,
            ctx.role.as_str(),
            "datasource.mask_suggestions.apply",
        )
        .with_actor(ctx.user_id.clone())
        .with_target(&id)
        .with_after(json!({
            "applied": selected
                .iter()
                .map(|mask| json!({
                    "column": mask.column,
                    "strategy": mask.strategy.as_str(),
                }))
                .collect::<Vec<_>>(),
        })),
    )
    .await;

    let masks = state.column_masks.list(&ctx.tenant_id, &id).await?;
    Ok(Json(ApiResponse::ok(ColumnMaskListDto {
        items: masks.into_iter().map(ColumnMaskDto::from).collect(),
    })))
}

async fn ensure_read(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    state.authorize(ctx, Permission::DatasourceRead)?;
    let record = owned_source(state, ctx, id).await?;
    state.authorize_datasource(ctx, id)?;
    Ok(record)
}

async fn ensure_write(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    state.authorize(ctx, Permission::DatasourceWrite)?;
    let record = owned_source(state, ctx, id).await?;
    state.authorize_datasource(ctx, id)?;
    Ok(record)
}

async fn owned_source(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(record),
        _ => Err(PlatformError::DataSourceNotFound(id.to_string()).into()),
    }
}
