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
