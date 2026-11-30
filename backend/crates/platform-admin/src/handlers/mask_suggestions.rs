//! Rule-based mask suggestions (interfaces.md §55).
//!
//! `suggest` is strictly read-only: it scans metadata and returns advice.
//! `apply` is the only path that writes, and it merges selected columns into the
//! source-local `column_masks` set (never a shared policy).

use std::collections::BTreeMap;

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_datasource::TableMetadata;
use platform_storage::{ColumnMask, DataSourceRecord, MaskStrategy};

use crate::ai::{AiClient, AiColumnInput, AiConfig};
use crate::dto::{
    normalize_mask_entries, ColumnMaskDto, ColumnMaskListDto, MaskSuggestionApplyRequest,
    MaskSuggestionDto, MaskSuggestionOccurrenceDto, MaskSuggestionQuery, MaskSuggestionsDto,
};
use crate::handlers::admin_changes::record_change;
use crate::handlers::datasource_docs::{collect_metadata, normalize_filter};
use crate::mask_suggestions::{build_suggestions, MAX_SUGGESTIONS};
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
    let ai = if req.use_ai {
        let config = AiConfig::from_env().ok_or_else(|| {
            PlatformError::Conflict("AI is not configured (ai_not_configured)".into())
        })?;
        Some(AiClient::new(config).map_err(|error| {
            PlatformError::Internal(format!("could not build AI client: {error}"))
        })?)
    } else {
        None
    };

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
    let mut items: Vec<MaskSuggestionDto> = suggestions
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
        .collect();

    let mut ai_error = None;
    if let Some(ai) = ai {
        let contexts = column_contexts(&metadata, &current);
        let seen: std::collections::HashSet<String> =
            items.iter().map(|item| item.column.clone()).collect();
        let inputs: Vec<AiColumnInput> = contexts
            .iter()
            .filter(|(column, context)| !context.primary_only && !seen.contains(*column))
            .filter_map(|(column, context)| {
                context.occurrences.first().map(|occurrence| AiColumnInput {
                    schema: occurrence.schema.clone(),
                    table: occurrence.table.clone(),
                    column: column.clone(),
                    data_type: occurrence.data_type.clone(),
                    comment: occurrence.comment.clone(),
                })
            })
            .take(1_000)
            .collect();
        if inputs.is_empty() {
            // Nothing ambiguous to ask about.
        } else {
            match ai.classify_columns(&inputs).await {
                Ok(judgements) => {
                    let mut merged: BTreeMap<String, (MaskStrategy, String)> = BTreeMap::new();
                    for judgement in judgements {
                        merged
                            .entry(judgement.column)
                            .or_insert((judgement.strategy, judgement.reason));
                    }
                    for (column, (strategy, reason)) in merged {
                        if seen.contains(&column) {
                            continue;
                        }
                        let Some(context) = contexts.get(&column) else {
                            continue;
                        };
                        if context.primary_only {
                            continue;
                        }
                        items.push(MaskSuggestionDto {
                            column: column.clone(),
                            occurrences: context.occurrences.clone(),
                            suggested_strategy: strategy.as_str().to_string(),
                            current_strategy: context
                                .current
                                .map(|strategy| strategy.as_str().to_string()),
                            confidence: "medium".into(),
                            source: "ai".into(),
                            reason: if reason.is_empty() {
                                "AI suggested a sensitive column".into()
                            } else {
                                reason
                            },
                            conflict: false,
                        });
                    }
                }
                Err(error) => ai_error = Some(error.code().to_string()),
            }
        }
    }
    items.sort_by(|a, b| a.column.cmp(&b.column));
    if items.len() > MAX_SUGGESTIONS {
        items.truncate(MAX_SUGGESTIONS);
    }
    Ok(Json(ApiResponse::ok(MaskSuggestionsDto {
        items,
        truncated: truncated || scope_truncated,
        ai_error,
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

struct ColumnContext {
    occurrences: Vec<MaskSuggestionOccurrenceDto>,
    current: Option<MaskStrategy>,
    primary_only: bool,
}

fn column_contexts(
    metadata: &[TableMetadata],
    current: &[ColumnMask],
) -> BTreeMap<String, ColumnContext> {
    let current: BTreeMap<String, MaskStrategy> = current
        .iter()
        .map(|mask| (mask.column.to_ascii_lowercase(), mask.strategy))
        .collect();
    let mut contexts: BTreeMap<String, ColumnContext> = BTreeMap::new();
    for table in metadata {
        for column in &table.columns {
            let key = column.name.to_ascii_lowercase();
            let primary = table
                .primary_key
                .iter()
                .any(|key| key.eq_ignore_ascii_case(&column.name));
            let entry = contexts
                .entry(key.clone())
                .or_insert_with(|| ColumnContext {
                    occurrences: Vec::new(),
                    current: current.get(&key).copied(),
                    primary_only: true,
                });
            if !primary {
                entry.primary_only = false;
            }
            if entry.occurrences.len() < 100 {
                entry.occurrences.push(MaskSuggestionOccurrenceDto {
                    schema: table.schema.clone(),
                    table: table.table.clone(),
                    data_type: column.data_type.clone(),
                    comment: column.comment.clone(),
                });
            }
        }
    }
    contexts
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
