//! AI session workspace handlers (`interfaces.md §57`, slice: sessions +
//! prompt templates). The SSE message endpoint lands in the next slice.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use platform_core::{Permission, TenantContext};
use platform_storage::{NewAiPromptTemplate, NewAiSession};

use crate::dto_ai::{
    AiMessageDto, AiPromptTemplateDto, AiPromptTemplateListDto, AiPromptTemplateUpsert,
    AiSessionDetailDto, AiSessionDto, AiSessionListDto, AiSessionListQuery, AiSessionSummaryDto,
    AiToolCallDto, CreateAiSessionRequest, MAX_SESSIONS_PER_USER,
};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Built-in templates are code-defined and read-only (§57.3).
const BUILTIN_TEMPLATES: &[(&str, &str, &str)] = &[
    (
        "builtin:default",
        "默认助手",
        "You are a database assistant for this platform. Use only the provided metadata; \
         never invent tables or columns. Explain briefly before calling a tool.",
    ),
    (
        "builtin:schema-review",
        "Schema 评审",
        "Review the provided schema metadata and report concrete risks: missing primary keys, \
         very wide tables, unindexed foreign keys, suspicious column names. Be concise.",
    ),
];

fn disabled() -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: "ai_session_disabled".into(),
        ..ApiError::default()
    }
}

fn session_missing() -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: "ai_session_not_found".into(),
        ..ApiError::default()
    }
}

fn template_missing() -> ApiError {
    ApiError::not_found("prompt_template_not_found")
}

fn template_builtin() -> ApiError {
    ApiError {
        status: 409,
        code: 409,
        message: "ai_prompt_template_builtin".into(),
        ..ApiError::default()
    }
}

fn limit_reached() -> ApiError {
    ApiError {
        status: 409,
        code: 409,
        message: "ai_session_limit_reached".into(),
        ..ApiError::default()
    }
}

fn datasource_missing() -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: "datasource_not_found".into(),
        ..ApiError::default()
    }
}

/// §57.3: every context data source must still be visible to the caller
/// (tenant match + principal scope). Called on create and on every message.
async fn ensure_context_visible(
    state: &AdminState,
    ctx: &TenantContext,
    context: &serde_json::Value,
) -> Result<(), ApiError> {
    let Some(ids) = context
        .get("datasource_ids")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for id in ids.iter().filter_map(serde_json::Value::as_str) {
        if !ctx.datasource_ids.is_empty() && !ctx.datasource_ids.iter().any(|allowed| allowed == id)
        {
            return Err(datasource_missing());
        }
        match state.datasources.get(id).await? {
            Some(record) if record.tenant_id == ctx.tenant_id => {}
            _ => return Err(datasource_missing()),
        }
    }
    Ok(())
}

/// §57.5: published documentation is injected as metadata context, capped by
/// bytes so a long overview can never crowd out the user's message.
async fn collect_docs_context(
    state: &AdminState,
    ctx: &TenantContext,
    context: &serde_json::Value,
) -> String {
    const MAX_TOTAL: usize = 12 * 1024;
    const MAX_OVERVIEW: usize = 4 * 1024;
    const MAX_TABLES: usize = 50;
    const MAX_TABLE_SUMMARY: usize = 300;
    const MAX_TABLE_DOCS: usize = 10;

    let Some(ids) = context
        .get("datasource_ids")
        .and_then(serde_json::Value::as_array)
    else {
        return String::new();
    };
    // Explicitly selected tables get their published body injected (§57.5);
    // the context shape has no datasource id, so every selected source is
    // probed for a matching `(schema, table)` document.
    let selected_tables: Vec<(String, String)> = context
        .get("tables")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("schema")?.as_str()?.to_string(),
                        item.get("table")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let repo = state.datasource_docs();
    let mut out = String::new();
    for id in ids.iter().filter_map(serde_json::Value::as_str).take(5) {
        if out.len() >= MAX_TOTAL {
            break;
        }
        let Ok(Some(revision)) = repo.published(&ctx.tenant_id, id).await else {
            continue;
        };
        let mut block = format!(
            "### Data source `{id}`\n{}\n",
            truncate_text(revision.overview_md.trim(), MAX_OVERVIEW)
        );
        if let Ok(tables) = repo.list_tables(&revision.id).await {
            if !tables.is_empty() {
                block.push_str("\nTables:\n");
                for table in tables.iter().take(MAX_TABLES) {
                    block.push_str(&format!(
                        "- {}.{}: {}\n",
                        table.schema_name,
                        table.table_name,
                        truncate_text(table.summary.trim(), MAX_TABLE_SUMMARY)
                    ));
                }
            }
        }
        for (schema, table) in selected_tables.iter().take(MAX_TABLE_DOCS) {
            if out.len() + block.len() >= MAX_TOTAL {
                break;
            }
            if let Ok(Some(doc)) = repo
                .get_table(&ctx.tenant_id, id, &revision.id, schema, table)
                .await
            {
                block.push_str(&format!(
                    "\n### Table `{schema}.{table}`\n{}\n",
                    truncate_text(doc.content_md.trim(), MAX_OVERVIEW)
                ));
            }
        }
        let remaining = MAX_TOTAL.saturating_sub(out.len());
        out.push_str(&truncate_text(&block, remaining));
        out.push('\n');
    }
    out
}

fn user_required() -> ApiError {
    ApiError {
        status: 403,
        code: 403,
        message: "ai_session_requires_user".into(),
        ..ApiError::default()
    }
}

fn require_user(ctx: &TenantContext) -> Result<String, ApiError> {
    ctx.user_id.clone().ok_or_else(user_required)
}

fn builtin_templates() -> Vec<AiPromptTemplateDto> {
    BUILTIN_TEMPLATES
        .iter()
        .map(|(id, name, prompt)| AiPromptTemplateDto {
            id: (*id).to_string(),
            name: (*name).to_string(),
            system_prompt: (*prompt).to_string(),
            version: 1,
            builtin: true,
            created_at: None,
            updated_at: None,
        })
        .collect()
}

pub async fn list_sessions(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(query): Query<AiSessionListQuery>,
) -> ApiResult<AiSessionListDto> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let user = require_user(&ctx)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let items = repo
        .list(&ctx.tenant_id, &user, limit)
        .await?
        .into_iter()
        .map(AiSessionSummaryDto::from)
        .collect();
    Ok(Json(ApiResponse::ok(AiSessionListDto { items })))
}

pub async fn create_session(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<CreateAiSessionRequest>,
) -> Result<(StatusCode, Json<ApiResponse<AiSessionDto>>), ApiError> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let user = require_user(&ctx)?;
    let (title, context) = req.into_parts()?;
    ensure_context_visible(&state, &ctx, &context).await?;
    if repo.count(&ctx.tenant_id, &user).await? >= MAX_SESSIONS_PER_USER {
        return Err(limit_reached());
    }
    let new = NewAiSession {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: ctx.tenant_id.clone(),
        user_id: user,
        title,
        context,
    };
    let row = repo.create(&new).await?;
    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(AiSessionDto::from(row))),
    ))
}

pub async fn get_session(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<AiSessionDetailDto> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let user = require_user(&ctx)?;
    let Some(session) = repo.get(&ctx.tenant_id, &user, &id).await? else {
        return Err(session_missing());
    };
    let messages = repo
        .list_messages(&id)
        .await?
        .into_iter()
        .map(AiMessageDto::from)
        .collect();
    let tool_calls = repo
        .list_tool_calls(&id)
        .await?
        .into_iter()
        .map(AiToolCallDto::from)
        .collect();
    Ok(Json(ApiResponse::ok(AiSessionDetailDto {
        id: session.id,
        title: session.title,
        context: session.context,
        created_at: session.created_at,
        updated_at: session.updated_at,
        messages,
        tool_calls,
    })))
}

pub async fn delete_session(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let user = require_user(&ctx)?;
    if !repo.delete(&ctx.tenant_id, &user, &id).await? {
        return Err(session_missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_templates(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<AiPromptTemplateListDto> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let mut items = builtin_templates();
    items.extend(
        repo.list_templates(&ctx.tenant_id)
            .await?
            .into_iter()
            .map(AiPromptTemplateDto::from),
    );
    Ok(Json(ApiResponse::ok(AiPromptTemplateListDto { items })))
}

pub async fn create_template(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<AiPromptTemplateUpsert>,
) -> Result<(StatusCode, Json<ApiResponse<AiPromptTemplateDto>>), ApiError> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let repo = state.ai().ok_or_else(disabled)?;
    let (name, system_prompt) = req.into_parts()?;
    let new = NewAiPromptTemplate {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: ctx.tenant_id.clone(),
        name,
        system_prompt,
    };
    let row = repo.create_template(&new).await?;
    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(AiPromptTemplateDto::from(row))),
    ))
}

pub async fn update_template(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<AiPromptTemplateUpsert>,
) -> ApiResult<AiPromptTemplateDto> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let repo = state.ai().ok_or_else(disabled)?;
    if id.starts_with("builtin:") {
        return Err(template_builtin());
    }
    let (name, system_prompt) = req.into_parts()?;
    let Some(row) = repo
        .update_template(&ctx.tenant_id, &id, &name, &system_prompt)
        .await?
    else {
        return Err(template_missing());
    };
    Ok(Json(ApiResponse::ok(AiPromptTemplateDto::from(row))))
}

pub async fn delete_template(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let repo = state.ai().ok_or_else(disabled)?;
    if id.starts_with("builtin:") {
        return Err(template_builtin());
    }
    if !repo.delete_template(&ctx.tenant_id, &id).await? {
        return Err(template_missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// §57.4: SSE message endpoint + tool orchestration
// ---------------------------------------------------------------------------

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use platform_core::PlatformError;
use platform_gateway::{GatewayError, McpRouter, ToolDescriptor};
use platform_storage::NewToolCall;
use tokio::sync::mpsc;

use crate::ai::AiChatBackend;
use crate::dto_ai::AiMessageRequest;

/// Metadata-only tools allowed by default (§57.5).
const AI_METADATA_TOOLS: &[&str] = &[
    "list_schemas",
    "list_tables",
    "describe_table",
    "inspect_metadata",
    "schema_snapshot",
    "search_schema",
    "search_schema_page",
];
/// Data tools only with `ai.allow_data_tools` (§57.5).
const AI_DATA_TOOLS: &[&str] = &["execute_query", "sample_data"];
const MAX_TOOL_CALLS_PER_MESSAGE: usize = 8;
const MAX_MESSAGES_PER_SESSION: usize = 200;

fn not_configured() -> ApiError {
    ApiError {
        status: 409,
        code: 409,
        message: "ai_not_configured".into(),
        ..ApiError::default()
    }
}

fn message_limit() -> ApiError {
    ApiError {
        status: 409,
        code: 409,
        message: "ai_message_limit_reached".into(),
        ..ApiError::default()
    }
}

fn builtin_prompt(id: &str) -> Option<&'static str> {
    BUILTIN_TEMPLATES
        .iter()
        .find(|(template_id, _, _)| *template_id == id)
        .map(|(_, _, prompt)| *prompt)
}

async fn resolve_prompt(
    repo: &platform_storage::AiSessionRepo,
    tenant_id: &str,
    requested: Option<&str>,
) -> Result<String, ApiError> {
    match requested {
        Some(id) if id.starts_with("builtin:") => builtin_prompt(id)
            .map(str::to_string)
            .ok_or_else(template_missing),
        Some(id) => repo
            .get_template(tenant_id, id)
            .await?
            .map(|template| template.system_prompt)
            .ok_or_else(template_missing),
        None => Ok(builtin_prompt("builtin:default")
            .unwrap_or("You are a database assistant.")
            .to_string()),
    }
}

/// Split `<ds>_<tool>`; `search_schema_page` must win over `search_schema` and
/// the write tool is recognised even though it is not in `BASE_TOOLS`.
fn base_tool_of(name: &str) -> Option<(&str, &str)> {
    let mut candidates: Vec<&str> = platform_mcp_server::BASE_TOOLS.to_vec();
    candidates.push(platform_mcp_server::WRITE_TOOL);
    candidates.sort_by_key(|tool| std::cmp::Reverse(tool.len()));
    for base in candidates {
        if let Some(prefix) = name.strip_suffix(base) {
            if let Some(id) = prefix.strip_suffix('_') {
                if !id.is_empty() {
                    return Some((id, base));
                }
            }
        }
    }
    None
}

/// Keep only the §57.5 allow-list. The write tool appears only with
/// `allow_write_tools` (deployment switch **and** per-message approval).
fn select_tools(
    descriptors: Vec<ToolDescriptor>,
    datasource_ids: &[String],
    allow_data_tools: bool,
    allow_write_tools: bool,
) -> Vec<ToolDescriptor> {
    descriptors
        .into_iter()
        .filter(|descriptor| {
            let Some((id, base)) = base_tool_of(&descriptor.name) else {
                return false;
            };
            // §57.5.1: the write tool needs both the deployment switch and the
            // per-message approval; the §20 gates still run at dispatch time.
            let permitted = if base == platform_mcp_server::WRITE_TOOL {
                allow_write_tools
            } else {
                AI_METADATA_TOOLS.contains(&base)
                    || (allow_data_tools && AI_DATA_TOOLS.contains(&base))
            };
            if !permitted {
                return false;
            }
            datasource_ids.is_empty() || datasource_ids.iter().any(|wanted| wanted == id)
        })
        .collect()
}

fn openai_tools(selected: &[ToolDescriptor]) -> Vec<serde_json::Value> {
    selected
        .iter()
        .map(|descriptor| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": descriptor.name,
                    "description": descriptor.description,
                    "parameters": descriptor.input_schema,
                }
            })
        })
        .collect()
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn sse(event: &str, data: serde_json::Value) -> Event {
    Event::default().event(event).data(data.to_string())
}

struct Orchestration {
    repo: platform_storage::AiSessionRepo,
    backend: Arc<dyn AiChatBackend>,
    router: Arc<McpRouter>,
    ctx: TenantContext,
    tenant_id: String,
    user_id: String,
    session_id: String,
    user_seq: i64,
    prompt: String,
    docs_context: String,
    content: String,
    tools: Vec<serde_json::Value>,
    tx: mpsc::Sender<Event>,
}

async fn run_orchestration(o: Orchestration) {
    use serde_json::json;

    let started = Instant::now();
    let system_prompt = if o.docs_context.trim().is_empty() {
        o.prompt.clone()
    } else {
        format!(
            "{}\n\nPublished documentation (metadata only):\n{}",
            o.prompt, o.docs_context
        )
    };
    let mut messages = vec![
        json!({ "role": "system", "content": system_prompt }),
        json!({ "role": "user", "content": o.content }),
    ];
    let mut calls = 0usize;

    loop {
        let outcome = {
            let tx_delta = o.tx.clone();
            let mut on_delta = move |text: &str| {
                let _ = tx_delta.try_send(sse("delta", json!({ "text": text })));
            };
            let tx_reasoning = o.tx.clone();
            let mut on_reasoning = move |text: &str| {
                let _ = tx_reasoning.try_send(sse("reasoning", json!({ "text": text })));
            };
            o.backend
                .complete_stream(
                    messages.clone(),
                    o.tools.clone(),
                    &mut on_delta,
                    &mut on_reasoning,
                )
                .await
        };
        let reply = match outcome {
            Ok(reply) => reply,
            Err(error) => {
                let _ =
                    o.tx.send(sse(
                        "error",
                        json!({ "code": error.code(), "message": error.to_string() }),
                    ))
                    .await;
                return;
            }
        };

        if !reply.tool_calls.is_empty() {
            let assistant_calls: Vec<serde_json::Value> = reply
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": call.arguments.to_string(),
                        }
                    })
                })
                .collect();
            messages.push(json!({
                "role": "assistant",
                "content": reply.content,
                "tool_calls": assistant_calls,
            }));

            for call in reply.tool_calls {
                if calls >= MAX_TOOL_CALLS_PER_MESSAGE {
                    let _ =
                        o.tx.send(sse(
                            "error",
                            json!({
                                "code": "ai_tool_call_limit",
                                "message": "too many tool calls in one message",
                            }),
                        ))
                        .await;
                    return;
                }
                let _ =
                    o.tx.send(sse(
                        "tool_call",
                        json!({
                            "call_index": calls,
                            "tool": call.name,
                            "arguments": call.arguments,
                        }),
                    ))
                    .await;

                let outcome = o
                    .router
                    .dispatch(&call.name, call.arguments.clone(), &o.ctx)
                    .await;
                let (status, excerpt, error) = match outcome {
                    Ok(value) => {
                        let text = serde_json::to_string(&value).unwrap_or_default();
                        ("ok", Some(truncate_text(&text, 4096)), None)
                    }
                    Err(GatewayError::Platform(PlatformError::Forbidden)) => {
                        ("denied", None, Some("forbidden".to_string()))
                    }
                    Err(error) => ("error", None, Some(truncate_text(&error.to_string(), 1024))),
                };

                let _ = o
                    .repo
                    .append_tool_call(
                        &o.session_id,
                        &NewToolCall {
                            message_seq: o.user_seq,
                            call_index: calls as i32,
                            tool_name: &call.name,
                            arguments: call.arguments.clone(),
                            status,
                            result_excerpt: excerpt.as_deref(),
                            error: error.as_deref(),
                        },
                    )
                    .await;
                let _ =
                    o.tx.send(sse(
                        "tool_result",
                        json!({ "call_index": calls, "status": status, "error": error }),
                    ))
                    .await;

                let content_for_model = excerpt
                    .or_else(|| error.clone())
                    .unwrap_or_else(|| "{}".to_string());
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": content_for_model,
                }));
                calls += 1;
            }
            continue;
        }

        let text = reply.content.unwrap_or_default();
        if text.trim().is_empty() {
            let _ =
                o.tx.send(sse(
                    "error",
                    json!({
                        "code": "ai_invalid_response",
                        "message": "assistant returned no content",
                    }),
                ))
                .await;
            return;
        }
        let seq = match o
            .repo
            .append_message(&o.session_id, "assistant", &text)
            .await
        {
            Ok(seq) => seq,
            Err(_) => {
                let _ =
                    o.tx.send(sse(
                        "error",
                        json!({ "code": "internal_error", "message": "failed to persist reply" }),
                    ))
                    .await;
                return;
            }
        };
        let _ =
            o.tx.send(sse(
                "done",
                json!({
                    "message_seq": seq,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "tool_calls": calls,
                }),
            ))
            .await;
        let _ = o.repo.touch(&o.tenant_id, &o.user_id, &o.session_id).await;
        return;
    }
}

pub async fn post_message(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<AiMessageRequest>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let repo = state.ai().ok_or_else(disabled)?.clone();
    let backend = state.ai_backend.clone().ok_or_else(not_configured)?;
    let user = require_user(&ctx)?;
    let Some(session) = repo.get(&ctx.tenant_id, &user, &id).await? else {
        return Err(session_missing());
    };
    ensure_context_visible(&state, &ctx, &session.context).await?;
    let docs_context = collect_docs_context(&state, &ctx, &session.context).await;

    let content = req.content.trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad_request("content must not be empty"));
    }
    if content.chars().count() > backend.max_input_chars() {
        return Err(ApiError::bad_request("message is too long"));
    }
    if repo.list_messages(&id).await?.len() >= MAX_MESSAGES_PER_SESSION {
        return Err(message_limit());
    }

    let prompt = resolve_prompt(&repo, &ctx.tenant_id, req.prompt_template_id.as_deref()).await?;
    let datasource_ids: Vec<String> = session
        .context
        .get("datasource_ids")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let allow_write_tools = req.approve_write_tools.unwrap_or(false) && state.ai_allow_write_tools;
    let tools = if req.use_tools.unwrap_or(true) {
        let selected = select_tools(
            state.mcp.list_tools(&ctx),
            &datasource_ids,
            state.ai_allow_data_tools,
            allow_write_tools,
        );
        openai_tools(&selected)
    } else {
        Vec::new()
    };

    let user_seq = repo.append_message(&id, "user", &content).await?;
    let _ = repo.touch(&ctx.tenant_id, &user, &id).await;

    let (tx, rx) = mpsc::channel::<Event>(32);
    let orchestration = Orchestration {
        repo: repo.clone(),
        backend,
        router: state.mcp.clone(),
        ctx: ctx.clone(),
        tenant_id: ctx.tenant_id.clone(),
        user_id: user,
        session_id: id,
        user_seq,
        prompt,
        docs_context,
        content,
        tools,
        tx,
    };
    tokio::spawn(run_orchestration(orchestration));

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|event| (Ok::<_, Infallible>(event), rx))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor(name: &str) -> ToolDescriptor {
        ToolDescriptor {
            name: name.to_string(),
            description: String::new(),
            input_schema: json!({ "type": "object" }),
            output_schema: None,
        }
    }

    #[test]
    fn default_tool_set_is_metadata_only_and_never_write() {
        let descriptors = vec![
            descriptor("ds_list_tables"),
            descriptor("ds_describe_table"),
            descriptor("ds_search_schema_page"),
            descriptor("ds_execute_query"),
            descriptor("ds_sample_data"),
            descriptor("ds_execute_statement"),
            descriptor("other_list_tables"),
        ];
        let selected = select_tools(descriptors, &["ds".to_string()], false, false);
        let names: Vec<&str> = selected.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "ds_list_tables",
                "ds_describe_table",
                "ds_search_schema_page"
            ]
        );
    }

    #[test]
    fn data_tools_require_the_flag_and_write_is_always_excluded() {
        let descriptors = vec![
            descriptor("ds_execute_query"),
            descriptor("ds_sample_data"),
            descriptor("ds_execute_statement"),
        ];
        let selected = select_tools(descriptors, &[], true, false);
        let names: Vec<&str> = selected.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["ds_execute_query", "ds_sample_data"]);
    }

    #[test]
    fn write_tool_needs_both_gates() {
        let descriptors = vec![
            descriptor("ds_execute_statement"),
            descriptor("ds_list_tables"),
        ];
        // Deployment switch off (or approval off) ⇒ no write tool.
        let selected = select_tools(descriptors.clone(), &[], false, false);
        let names: Vec<&str> = selected.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["ds_list_tables"]);
        // Both gates on ⇒ the write tool is offered (dispatch still applies §20).
        let selected = select_tools(descriptors, &[], false, true);
        let names: Vec<&str> = selected.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["ds_execute_statement", "ds_list_tables"]);
    }

    #[test]
    fn empty_selection_means_all_datasources() {
        let descriptors = vec![descriptor("a_list_tables"), descriptor("b_list_tables")];
        let selected = select_tools(descriptors, &[], false, false);
        assert_eq!(selected.len(), 2);
    }
}
