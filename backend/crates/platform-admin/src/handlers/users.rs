//! User management handlers (`/api/v1/users*`, `docs/interfaces.md` §5.3).
//!
//! Admin-only, enforced through the shared [`AdminState::authorize`] rule
//! (`user:manage`, §21). Every read and write is scoped to the caller's
//! tenant; a cross-tenant or unknown `{id}` is reported as `404` so existence
//! never leaks (§15.1). `password` is inbound-only and hashed with Argon2id
//! before storage, mirroring the CLI path (§3.7).

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use platform_auth::hash_password;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::user::UserMutation;
use platform_storage::{NewAdminChange, NewUser, UserSort};

use crate::dto::{
    normalize_paging, parse_role, parse_sort, CreateUserRequest, UpdateUserRoleRequest, UserDto,
    UserListQuery,
};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::state::AdminState;

/// A `409` for a business-rule conflict (§5.3), via the shared error variant.
fn conflict(message: impl Into<String>) -> ApiError {
    PlatformError::Conflict(message.into()).into()
}

/// A `404` for an unknown / cross-tenant id (§5.3, §15.1).
fn not_found(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: message.into(),
        ..ApiError::default()
    }
}

/// True when the storage error is a Postgres unique-constraint violation
/// (`23505`) — the duplicate-username race the pre-check cannot fully cover.
fn is_duplicate(err: &PlatformError) -> bool {
    matches!(
        err,
        PlatformError::DatabaseError(sqlx::Error::Database(db))
            if db.code().as_deref() == Some("23505")
    )
}

/// `GET /api/v1/users` — the caller tenant's users, paginated (§2).
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<UserListQuery>,
) -> ApiResult<PageResult<UserDto>> {
    state.authorize(&ctx, Permission::UserManage)?;
    let (page, page_size, offset) = normalize_paging(params.page, params.page_size);
    let sort = parse_sort(
        params.sort_by.as_deref(),
        params.order.as_deref(),
        UserSort::WHITELIST,
    )?;

    let items = state
        .users
        .list_page(&ctx.tenant_id, sort, i64::from(page_size), offset)
        .await?;
    let total = state.users.count_by_tenant(&ctx.tenant_id).await?;

    Ok(Json(ApiResponse::ok(PageResult::new(
        items.into_iter().map(UserDto::from_user).collect(),
        u64::try_from(total).unwrap_or(0),
        page,
        page_size,
    ))))
}

/// `POST /api/v1/users` — create a user in the caller's tenant.
pub async fn create(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<CreateUserRequest>,
) -> ApiResult<UserDto> {
    state.authorize(&ctx, Permission::UserManage)?;

    let username = req.username.trim();
    if username.is_empty() || req.password.is_empty() {
        return Err(ApiError::bad_request(
            "`username` and `password` must not be empty",
        ));
    }
    let role = parse_role(&req.role)?;

    if state
        .users
        .get_by_username(&ctx.tenant_id, username)
        .await?
        .is_some()
    {
        return Err(conflict(format!(
            "username `{username}` is already taken in this tenant"
        )));
    }

    let password_hash = hash_password(&req.password)?;
    let new_user = NewUser::new(
        uuid::Uuid::new_v4().to_string(),
        ctx.tenant_id.clone(),
        username,
        password_hash,
        role,
    );
    let user = match state.users.create(new_user).await {
        Ok(user) => user,
        // A concurrent create slipped past the pre-check — still a 409, not a 500.
        Err(err) if is_duplicate(&err) => {
            return Err(conflict(format!(
                "username `{username}` is already taken in this tenant"
            )))
        }
        Err(err) => return Err(err.into()),
    };

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "user.create")
            .with_actor(ctx.user_id.clone())
            .with_target(&user.id)
            .with_after(serde_json::json!({
                "username": user.username,
                "role": user.role.as_str(),
            })),
    )
    .await;

    Ok(Json(ApiResponse::ok(UserDto::from_user(user))))
}

/// `PATCH /api/v1/users/{id}/role` — change a user's role.
pub async fn update_role(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<UpdateUserRoleRequest>,
) -> ApiResult<UserDto> {
    state.authorize(&ctx, Permission::UserManage)?;
    // §21.2 #1: no self-escalation (or accidental self-demotion). Checked
    // before any storage work, and even when the target role is unchanged.
    if ctx.user_id.as_deref() == Some(id.as_str()) {
        return Err(conflict("you cannot change your own role"));
    }
    let role = parse_role(&req.role)?;
    let previous_role = state
        .users
        .get_scoped(&ctx.tenant_id, &id)
        .await?
        .map(|user| user.role.as_str().to_string());

    match state.users.update_role(&ctx.tenant_id, &id, role).await? {
        UserMutation::Applied => {}
        UserMutation::NotFound => return Err(not_found(format!("user `{id}` not found"))),
        UserMutation::LastAdmin => {
            return Err(conflict(
                "cannot demote the tenant's last admin; promote another user first",
            ))
        }
    }

    let user = state
        .users
        .get_scoped(&ctx.tenant_id, &id)
        .await?
        .ok_or_else(|| not_found(format!("user `{id}` not found")))?;

    if let Some(previous) = previous_role {
        record_change(
            &state,
            NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "user.role")
                .with_actor(ctx.user_id.clone())
                .with_target(&id)
                .with_before(serde_json::json!({ "role": previous }))
                .with_after(serde_json::json!({ "role": user.role.as_str() }))
                .reversible(true),
        )
        .await;
    }

    Ok(Json(ApiResponse::ok(UserDto::from_user(user))))
}

/// `DELETE /api/v1/users/{id}` — delete a user.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    state.authorize(&ctx, Permission::UserManage)?;

    if ctx.user_id.as_deref() == Some(id.as_str()) {
        return Err(conflict("you cannot delete your own account"));
    }

    let existing = state.users.get_scoped(&ctx.tenant_id, &id).await?;

    match state.users.delete(&ctx.tenant_id, &id).await? {
        UserMutation::Applied => {
            if let Some(user) = existing {
                record_change(
                    &state,
                    NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "user.delete")
                        .with_actor(ctx.user_id.clone())
                        .with_target(&id)
                        .with_before(serde_json::json!({
                            "username": user.username,
                            "role": user.role.as_str(),
                        })),
                )
                .await;
            }
            Ok(Json(ApiResponse::ok(())))
        }
        UserMutation::NotFound => Err(not_found(format!("user `{id}` not found"))),
        UserMutation::LastAdmin => Err(conflict("cannot delete the tenant's last admin")),
    }
}

/// `POST /api/v1/users/{id}/tokens/revoke` — invalidate every JWT issued to the
/// user (§23.3). Old tokens are rejected on their **next** request; the user has
/// to log in again. Idempotent: each call bumps the generation by one.
pub async fn revoke_tokens(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.authorize(&ctx, Permission::UserManage)?;
    let Some(token_version) = state.users.bump_token_version(&ctx.tenant_id, &id).await? else {
        return Err(not_found(format!("user `{id}` not found")));
    };
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "user.revoke_tokens")
            .with_actor(ctx.user_id.clone())
            .with_target(&id)
            .with_before(serde_json::json!({ "token_version": token_version.saturating_sub(1) }))
            .with_after(serde_json::json!({ "token_version": token_version })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/users/{id}/totp/reset` — clear a user's TOTP binding (§5.3/§51).
///
/// Admin-only, tenant-scoped; bumps `token_version` so any session minted before
/// the reset is rejected. The change log records only the boolean, never the
/// secret.
pub async fn reset_totp(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.authorize(&ctx, Permission::UserManage)?;
    let user = state
        .users
        .get_scoped(&ctx.tenant_id, &id)
        .await?
        .ok_or_else(|| not_found(format!("user `{id}` not found")))?;
    if !state.users.clear_totp(&ctx.tenant_id, &id, true).await? {
        return Err(not_found(format!("user `{id}` not found")));
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "user.totp_reset")
            .with_actor(ctx.user_id.clone())
            .with_target(&id)
            .with_before(serde_json::json!({ "totp_enabled": user.totp_enabled }))
            .with_after(serde_json::json!({ "totp_enabled": false })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_and_not_found_carry_expected_status() {
        let c = conflict("duplicate username");
        assert_eq!((c.status, c.code), (409, 409));
        assert!(c.message.contains("duplicate"));

        let n = not_found("user `x` not found");
        assert_eq!((n.status, n.code), (404, 404));
    }

    #[test]
    fn unique_violation_is_detected_by_sqlstate() {
        // `PlatformError::DatabaseError` from a duplicate insert reports 23505.
        // We cannot build a real sqlx::Error::Database here, so assert the
        // negative path plus the non-DB path.
        assert!(!is_duplicate(&PlatformError::Internal("nope".into())));
        assert!(!is_duplicate(&PlatformError::BadRequest("nope".into())));
    }
}
