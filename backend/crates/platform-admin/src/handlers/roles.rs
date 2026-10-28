//! Role-grant handlers (`/api/v1/roles/{role}/grants`, interfaces v2 §11).
//!
//! Reading and writing grants requires `role:manage` (§21.1). A successful
//! `PUT` refreshes the shared `GrantStore`, so the new rule applies to the very
//! next request — including MCP tool calls, which read the same store.

use std::collections::HashSet;
use std::str::FromStr;

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{Permission, PlatformError, Role, TenantContext};
use platform_storage::NewAdminChange;

use crate::dto::{GrantDto, RoleGrantsDto, RoleGrantsRequest};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Reload the shared grant snapshot from storage.
pub(crate) async fn refresh_grants(state: &AdminState) -> Result<(), ApiError> {
    let table = state.role_grants.load_table().await?;
    state.grants.replace(table);
    Ok(())
}

/// A `409` for the self-escalation guard (§21.2 #2), mirroring `handlers::users`.
fn conflict(message: impl Into<String>) -> ApiError {
    PlatformError::Conflict(message.into()).into()
}

fn parse_role(role: &str) -> Result<Role, ApiError> {
    Role::from_str(role).map_err(|_| ApiError::bad_request(format!("unknown role: `{role}`")))
}

async fn grants_of(
    state: &AdminState,
    tenant_id: &str,
    role: Role,
) -> Result<Vec<GrantDto>, ApiError> {
    let rows = state.role_grants.list_for_role(tenant_id, role).await?;
    Ok(rows
        .into_iter()
        .map(|row| GrantDto {
            kind: row.kind,
            target: row.target,
            allow: row.allow,
        })
        .collect())
}

/// `GET /api/v1/roles/{role}/grants` — the grants stored for one role.
pub async fn get_grants(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(role): Path<String>,
) -> ApiResult<RoleGrantsDto> {
    state.authorize(&ctx, Permission::RoleManage)?;
    let role = parse_role(&role)?;

    Ok(Json(ApiResponse::ok(RoleGrantsDto {
        role: role.as_str().to_string(),
        grants: grants_of(&state, &ctx.tenant_id, role).await?,
    })))
}

/// `PUT /api/v1/roles/{role}/grants` — replace every grant for one role.
pub async fn put_grants(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(role): Path<String>,
    Json(req): Json<RoleGrantsRequest>,
) -> ApiResult<RoleGrantsDto> {
    state.authorize(&ctx, Permission::RoleManage)?;
    let role = parse_role(&role)?;

    // Narrowing admin could revoke `role:manage` from the only role that can
    // edit grants — an unrecoverable lockout with no UI path back.
    if role == Role::Admin {
        return Err(ApiError::bad_request(
            "the `admin` role cannot be narrowed: revoking its grants could lock every administrator out",
        ));
    }

    // §21.2 #2: a caller holding `role:manage` must not widen their own role
    // (that would let an operator grant itself `settings:manage` / `db:write`,
    // defeating the §21 split). Admin was already rejected above.
    if ctx.role == role {
        return Err(conflict("you cannot edit grants for your own role"));
    }

    // A duplicate (kind, target) would violate the table's primary key; reject it
    // as a client error instead of surfacing a 500.
    let mut seen = HashSet::new();
    for grant in &req.grants {
        if !seen.insert((grant.kind.clone(), grant.target.clone())) {
            return Err(ApiError::bad_request(format!(
                "duplicate grant for {} `{}`",
                grant.kind, grant.target
            )));
        }
    }

    let before = grants_of(&state, &ctx.tenant_id, role).await?;

    let grants = req
        .grants
        .iter()
        .map(GrantDto::to_grant)
        .collect::<Result<Vec<_>, _>>()?;

    state
        .role_grants
        .replace_for_role(&ctx.tenant_id, role, &grants)
        .await?;
    refresh_grants(&state).await?;

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "role_grants.replace")
            .with_actor(ctx.user_id.clone())
            .with_target(role.as_str())
            .with_before(serde_json::to_value(&before).unwrap_or_else(|_| serde_json::json!([])))
            .with_after(serde_json::to_value(&req.grants).unwrap_or_else(|_| serde_json::json!([])))
            .reversible(true),
    )
    .await;

    Ok(Json(ApiResponse::ok(RoleGrantsDto {
        role: role.as_str().to_string(),
        grants: grants_of(&state, &ctx.tenant_id, role).await?,
    })))
}
