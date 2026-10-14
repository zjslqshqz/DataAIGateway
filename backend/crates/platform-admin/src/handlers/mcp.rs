//! MCP handlers: tool listing / calling (`/api/v1/mcp/tools*`) and external
//! federated targets (`/api/v1/mcp/external*`).
//!
//! Tool listing and dispatch are delegated to `platform-gateway`'s
//! [`McpRouter`](platform_gateway::McpRouter), which resolves `<target>_<tool>`
//! names and enforces tenant authorization.

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{PlatformError, TenantContext};
use platform_storage::{ExternalTarget, NewExternalTarget};
use serde_json::Value;
use uuid::Uuid;

use super::authorize;
use crate::dto::{ExternalTargetRequest, ToolCallRequest, ToolDescriptorDto};
use crate::response::{ApiResponse, ApiResult};
use crate::state::AdminState;

/// `GET /api/v1/mcp/tools` — tools visible to the caller, grouped implicitly by
/// their `<target>_` prefix.
pub async fn list_tools(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ToolDescriptorDto>> {
    authorize(ctx.role.can_call_tools())?;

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
    authorize(ctx.role.can_call_tools())?;

    let result = state.mcp.dispatch(&name, req.arguments, &ctx).await?;
    Ok(Json(ApiResponse::ok(result)))
}

/// `GET /api/v1/mcp/external` — list federated external MCP targets.
pub async fn list_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ExternalTarget>> {
    authorize(ctx.role.can_read_datasource())?;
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
    authorize(ctx.role.can_write_datasource())?;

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
    authorize(ctx.role.can_write_datasource())?;

    match state.external.get(&id).await? {
        Some(target) if target.tenant_id == ctx.tenant_id => {}
        _ => return Err(PlatformError::ToolNotFound(id).into()),
    }
    if !state.external.delete(&id).await? {
        return Err(PlatformError::ToolNotFound(id).into());
    }
    Ok(Json(ApiResponse::ok(())))
}
