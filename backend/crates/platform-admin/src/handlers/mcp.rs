//! MCP handlers: tool listing / calling (`/api/v1/mcp/tools*`) and external
//! federated targets (`/api/v1/mcp/external*`).
//!
//! Tool listing and dispatch are delegated to `platform-gateway`'s
//! [`McpRouter`](platform_gateway::McpRouter), which resolves `<target>_<tool>`
//! names and enforces tenant authorization.

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_gateway::resolve_tool_name;
use platform_mcp_server::{PromptBody, ResourceBody, BASE_TOOLS};
use platform_storage::{DataSourceFilter, ExternalTarget, NewExternalTarget, NewToolPolicy};
use serde_json::Value;
use uuid::Uuid;

use crate::dto::{
    ExternalTargetRequest, PromptsDto, ReadResourceRequest, RenderPromptRequest, ResourcesDto,
    ToolCallRequest, ToolDescriptorDto, ToolPolicyDto, ToolPolicyRequest,
};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// `GET /api/v1/mcp/tools` — tools visible to the caller, grouped implicitly by
/// their `<target>_` prefix.
pub async fn list_tools(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ToolDescriptorDto>> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let tools = state
        .mcp
        .list_tools(&ctx)
        .into_iter()
        .map(|desc| ToolDescriptorDto {
            name: desc.name,
            description: desc.description,
            input_schema: desc.input_schema,
        })
        .collect();

    Ok(Json(ApiResponse::ok(tools)))
}

/// `POST /api/v1/mcp/tools/{name}/call` — invoke one tool. The router resolves
/// the target, checks the caller may reach it (`403`), and delegates to the
/// executor; its [`GatewayError`](platform_gateway::GatewayError) maps straight
/// onto the envelope (including `429`).
pub async fn call_tool(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<ToolCallRequest>,
) -> ApiResult<Value> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let result = state.mcp.dispatch(&name, req.arguments, &ctx).await?;
    Ok(Json(ApiResponse::ok(result)))
}

/// `GET /api/v1/mcp/external` — list federated external MCP targets.
pub async fn list_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ExternalTarget>> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    Ok(Json(ApiResponse::ok(
        state.external.list_by_tenant(&ctx.tenant_id).await?,
    )))
}

/// `POST /api/v1/mcp/external` — register an external MCP target.
pub async fn create_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<ExternalTargetRequest>,
) -> ApiResult<ExternalTarget> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;

    let id = Uuid::new_v4().to_string();
    let target = NewExternalTarget {
        id: id.clone(),
        tenant_id: ctx.tenant_id.clone(),
        name: req.name,
        url: req.url,
        transport: req.transport,
        auth_ref: req.auth_ref,
        enabled: req.enabled,
    };
    state.external.save(&target).await?;

    let saved = state
        .external
        .get(&id)
        .await?
        .ok_or_else(|| PlatformError::Internal("external target vanished after save".into()))?;
    Ok(Json(ApiResponse::ok(saved)))
}

/// `DELETE /api/v1/mcp/external/:id`.
pub async fn delete_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;

    match state.external.get(&id).await? {
        Some(target) if target.tenant_id == ctx.tenant_id => {}
        _ => return Err(PlatformError::ToolNotFound(id).into()),
    }
    if !state.external.delete(&id).await? {
        return Err(PlatformError::ToolNotFound(id).into());
    }
    Ok(Json(ApiResponse::ok(())))
}

// ---------------------------------------------------------------------------
// Tool policies (`docs/interfaces.md` §10)
// ---------------------------------------------------------------------------

/// Split a qualified `<datasource_id>_<tool>` name against the tenant's data
/// sources. Longest-prefix matching (inside `resolve_tool_name`) means ids that
/// contain underscores still resolve correctly.
async fn resolve_qualified(
    state: &AdminState,
    ctx: &TenantContext,
    name: &str,
) -> Result<(String, String), ApiError> {
    let sources = state
        .datasources
        .list_by_tenant(&ctx.tenant_id, &DataSourceFilter::default())
        .await?;
    let targets: Vec<String> = sources.into_iter().map(|s| s.id).collect();

    let qualified = resolve_tool_name(name, &targets);
    let Some(datasource_id) = qualified.target else {
        return Err(ApiError::bad_request(format!(
            "`{name}` is not a qualified tool name (`<datasource_id>_<tool>`)"
        )));
    };
    if !BASE_TOOLS.contains(&qualified.tool.as_str()) {
        return Err(ApiError::bad_request(format!(
            "unknown tool `{}` (expected one of: {})",
            qualified.tool,
            BASE_TOOLS.join(", ")
        )));
    }
    Ok((datasource_id, qualified.tool))
}

/// Reload the shared in-memory policy snapshot so the change applies to the very
/// next tool call (no restart, no cache wait).
async fn refresh_policies(state: &AdminState) -> Result<(), ApiError> {
    let table = state.tool_policies.load_table().await?;
    state.policies.replace(table);
    Ok(())
}

/// `GET /api/v1/mcp/tools/{name}/policy` — the composed policy for one tool
/// (stored row if present, otherwise the global defaults).
pub async fn get_tool_policy(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<ToolPolicyDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let (datasource_id, tool) = resolve_qualified(&state, &ctx, &name).await?;

    let policy = state
        .policies
        .resolve(&ctx.tenant_id, &datasource_id, &tool);
    Ok(Json(ApiResponse::ok(ToolPolicyDto::new(
        &name,
        &datasource_id,
        &tool,
        &policy,
    ))))
}

/// `PUT /api/v1/mcp/tools/{name}/policy` — overwrite one tool's policy. Sending
/// `enabled: true` with every limit omitted restores default behaviour (there is
/// deliberately no `DELETE`).
pub async fn put_tool_policy(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<ToolPolicyRequest>,
) -> ApiResult<ToolPolicyDto> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    req.validate()?;
    let (datasource_id, tool) = resolve_qualified(&state, &ctx, &name).await?;

    let policy = req.into_policy();
    state
        .tool_policies
        .upsert(&NewToolPolicy::new(
            &ctx.tenant_id,
            &datasource_id,
            &tool,
            policy,
        ))
        .await?;
    refresh_policies(&state).await?;

    Ok(Json(ApiResponse::ok(ToolPolicyDto::new(
        &name,
        &datasource_id,
        &tool,
        &policy,
    ))))
}

// ---------------------------------------------------------------------------
// Resources / prompts (`docs/interfaces.md` §12 / §12.1)
// ---------------------------------------------------------------------------
//
// The REST mirror of the MCP `resources/*` and `prompts/*` methods. Content is
// built by `platform-mcp-server::McpCatalog` (the one place with schema
// introspection); these handlers only apply the HTTP-layer permission and wrap
// the result in the shared envelope. Authorization follows §12.1 exactly: the
// list endpoints need `datasource:read`, reading/rendering needs `tool:call`
// (the same gates the MCP side applies). Data-source-level visibility is
// enforced *inside* the catalog, which is also where a denied `read` becomes a
// `403` and an unknown URI / prompt a `404`.

/// `GET /api/v1/mcp/resources` — visible resources (`items`) plus templates.
pub async fn list_resources(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<ResourcesDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    Ok(Json(ApiResponse::ok(ResourcesDto {
        items: state.catalog.list_resources(&ctx),
        templates: state.catalog.list_templates(&ctx),
    })))
}

/// `POST /api/v1/mcp/resources/read` — read one `db://…` resource.
pub async fn read_resource(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<ReadResourceRequest>,
) -> ApiResult<ResourceBody> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let body = state.catalog.read(&ctx, &req.uri).await?;
    Ok(Json(ApiResponse::ok(body)))
}

/// `GET /api/v1/mcp/prompts` — the global prompt templates.
pub async fn list_prompts(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<PromptsDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    Ok(Json(ApiResponse::ok(PromptsDto {
        items: state.catalog.list_prompts(),
    })))
}

/// `POST /api/v1/mcp/prompts/{name}/render` — render one prompt to messages.
pub async fn render_prompt(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<RenderPromptRequest>,
) -> ApiResult<PromptBody> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let body = state
        .catalog
        .render_prompt(&ctx, &name, &req.arguments)
        .await?;
    Ok(Json(ApiResponse::ok(body)))
}
