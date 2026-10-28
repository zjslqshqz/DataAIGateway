//! Admin change log (`/api/v1/admin-changes*`, interfaces §22).
//!
//! `GET` lists the caller tenant's recorded permission changes (`audit:read`).
//! `POST /{id}/rollback` re-applies the stored `before` value; the permission
//! required is the one that governs the original change (`user:manage` for a
//! role change, `role:manage` for a grant replacement), so a reader cannot undo
//! what they could not have done.

use std::str::FromStr;

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use platform_core::{Permission, Role, TenantContext};
use platform_storage::user::UserMutation;
use platform_storage::{AdminChangeQuery, NewAdminChange};
use serde_json::json;

use crate::dto::{normalize_paging, AdminChangeQueryParams, GrantDto};
use crate::handlers::roles::refresh_grants;
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::state::AdminState;

/// A `409` for business conflicts (already rolled back, last admin, own role).
fn conflict(message: impl Into<String>) -> ApiError {
    platform_core::PlatformError::Conflict(message.into()).into()
}

/// A `404` for an unknown / cross-tenant change id (§15.1).
fn not_found(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: message.into(),
    }
}

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message)
}

/// Record one change, best-effort.
///
/// The admin write has already committed when this runs; a logging failure must
/// not turn a successful change into a 5xx. The warning is the signal to alert
/// on (§22.5).
pub(crate) async fn record_change(state: &AdminState, change: NewAdminChange) {
    let action = change.action.clone();
    if let Err(e) = state.admin_changes.record(&change).await {
        tracing::warn!(error = %e, %action, "could not record admin change");
    }
}

/// `GET /api/v1/admin-changes` — newest first, filterable by `action`.
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<AdminChangeQueryParams>,
) -> ApiResult<PageResult<platform_storage::AdminChange>> {
    state.authorize(&ctx, Permission::AuditRead)?;
    let (page, page_size, offset) = normalize_paging(params.page, params.page_size);

    let mut filter = AdminChangeQuery::for_tenant(&ctx.tenant_id);
    filter.action = params.action.clone();
    filter.limit = i64::from(page_size);
    filter.offset = offset;

    let result = state.admin_changes.query(&filter).await?;
    Ok(Json(ApiResponse::ok(PageResult::new(
        result.items,
        result.total as u64,
        page,
        page_size,
    ))))
}

/// `POST /api/v1/admin-changes/{id}/rollback` — re-apply the stored `before`.
///
/// `user.role` and `role_grants.replace` are reversible (§22.1); everything else
/// (create / delete) is 400. The same guards as the original endpoints apply, so
/// a rollback can never demote the last admin, change the caller's own role, or
/// edit the caller's own grants.
pub async fn rollback(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<i64>,
) -> ApiResult<serde_json::Value> {
    let Some(change) = state.admin_changes.get(&ctx.tenant_id, id).await? else {
        return Err(not_found(format!("change `{id}` not found")));
    };
    if !change.reversible {
        return Err(bad_request("this change is not reversible"));
    }
    if change.rolled_back_at.is_some() {
        return Err(conflict("this change was already rolled back"));
    }

    let target = change.target.clone().unwrap_or_default();
    match change.action.as_str() {
        "user.role" => {
            state.authorize(&ctx, Permission::UserManage)?;
            if ctx.user_id.as_deref() == Some(target.as_str()) {
                return Err(conflict("you cannot change your own role"));
            }
            let role = change
                .before
                .as_ref()
                .and_then(|value| value.get("role"))
                .and_then(|value| value.as_str())
                .ok_or_else(|| bad_request("stored change has no previous role"))?;
            let role = Role::from_str(role)
                .map_err(|_| bad_request("stored change names an unknown role"))?;
            match state
                .users
                .update_role(&ctx.tenant_id, &target, role)
                .await?
            {
                UserMutation::Applied => {}
                UserMutation::NotFound => {
                    return Err(not_found(format!("user `{target}` not found")));
                }
                UserMutation::LastAdmin => {
                    return Err(conflict(
                        "cannot demote the tenant's last admin; promote another user first",
                    ));
                }
            }
        }
        "settings.update" => {
            state.authorize(&ctx, Permission::SettingsManage)?;
            let before: std::collections::BTreeMap<String, serde_json::Value> =
                serde_json::from_value(change.before.clone().unwrap_or_else(|| json!({})))
                    .map_err(|_| bad_request("stored change has malformed settings"))?;
            let mut restored = std::collections::BTreeMap::new();
            for (key, value) in &before {
                if value.is_null() {
                    // The key did not exist before the change: delete it again.
                    state.settings.delete(&ctx.tenant_id, key).await?;
                } else {
                    state.settings.set(&ctx.tenant_id, key, value).await?;
                    restored.insert(key.clone(), value.clone());
                }
            }
            if !restored.is_empty() {
                crate::handlers::settings::apply_to_hot(&state, &restored)?;
            }
        }
        "role_grants.replace" => {
            state.authorize(&ctx, Permission::RoleManage)?;
            let role = Role::from_str(&target)
                .map_err(|_| bad_request("stored change names an unknown role"))?;
            if role == Role::Admin {
                return Err(bad_request(
                    "the `admin` role cannot be narrowed: revoking its grants could lock every administrator out",
                ));
            }
            if ctx.role == role {
                return Err(conflict("you cannot edit grants for your own role"));
            }
            let previous: Vec<GrantDto> =
                serde_json::from_value(change.before.clone().unwrap_or_else(|| json!([])))
                    .map_err(|_| bad_request("stored change has malformed grants"))?;
            let grants = previous
                .iter()
                .map(GrantDto::to_grant)
                .collect::<Result<Vec<_>, _>>()?;
            state
                .role_grants
                .replace_for_role(&ctx.tenant_id, role, &grants)
                .await?;
            refresh_grants(&state).await?;
        }
        _ => return Err(bad_request("this change is not reversible")),
    }

    // Consume the row only after the write succeeded, so a rejected rollback
    // (409/400 above) leaves it retryable. Two concurrent rollbacks of the same
    // row both apply the same `before` (idempotent) and the loser gets a 409.
    if !state
        .admin_changes
        .mark_rolled_back(&ctx.tenant_id, id)
        .await?
    {
        return Err(conflict("this change was already rolled back"));
    }

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "admin_change.rollback")
            .with_actor(ctx.user_id.clone())
            .with_target(id.to_string())
            .with_before(json!({ "consumed_change": id }))
            .with_after(json!({ "action": change.action, "target": target })),
    )
    .await;

    Ok(Json(ApiResponse::ok(json!({ "rolled_back": id }))))
}
