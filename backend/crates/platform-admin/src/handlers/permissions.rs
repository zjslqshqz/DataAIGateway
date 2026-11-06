//! Permission preview (`/api/v1/users/{id}/permissions`, §27).
//!
//! Answers "what can this user actually do?". The result must match a real call
//! with that user's token, so it goes through the same `GrantStore` rule and the
//! same `McpRouter::list_tools`. Read-only: no token, no writes, no audit.

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, TenantContext};

use crate::dto::PermissionPreviewDto;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

fn not_found(id: &str) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: format!("user `{id}` not found"),
        ..ApiError::default()
    }
}

/// `GET /api/v1/users/{id}/permissions` — effective operations + visible tools.
pub async fn preview(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<PermissionPreviewDto> {
    state.authorize(&ctx, Permission::UserManage)?;
    let user = state
        .users
        .get_scoped(&ctx.tenant_id, &id)
        .await?
        .ok_or_else(|| not_found(&id))?;

    // §27.2: the subject is the *target* user, never the caller.
    let subject = TenantContext {
        tenant_id: user.tenant_id.clone(),
        user_id: Some(user.id.clone()),
        role: user.role,
        datasource_ids: Vec::new(),
    };

    let operations: Vec<String> = Permission::ALL
        .iter()
        .filter(|permission| state.authorize(&subject, **permission).is_ok())
        .map(|permission| permission.as_str().to_string())
        .collect();

    let mut tools: Vec<String> = state
        .mcp
        .list_tools(&subject)
        .into_iter()
        .map(|descriptor| descriptor.name)
        .collect();
    tools.sort();

    Ok(Json(ApiResponse::ok(PermissionPreviewDto {
        user_id: user.id,
        tenant_id: user.tenant_id,
        role: user.role.as_str().to_string(),
        operations,
        tools,
    })))
}
