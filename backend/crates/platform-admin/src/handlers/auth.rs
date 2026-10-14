//! `POST /api/v1/auth/login` (public) and `GET /api/v1/auth/userinfo` (authed).

use axum::extract::{Extension, State};
use axum::Json;
use chrono::Utc;
use platform_auth::verify_password;
use platform_core::{PlatformError, TenantContext};

use crate::dto::{LoginRequest, LoginResponse, UserInfoResponse};
use crate::response::{ApiResponse, ApiResult};
use crate::state::AdminState;

/// Resolve the user within the default tenant, verify the password and mint a
/// JWT. A missing user and a wrong password both yield `401 Unauthorized`.
pub async fn login(
    State(state): State<AdminState>,
    Json(req): Json<LoginRequest>,
) -> ApiResult<LoginResponse> {
    let user = state
        .users
        .get_by_username(&state.default_tenant, &req.username)
        .await?
        .ok_or(PlatformError::Unauthorized)?;

    verify_password(&req.password, &user.password_hash)?;

    let token = state.auth.issue_token(
        user.id.clone(),
        user.tenant_id.clone(),
        user.role,
        Vec::new(),
    )?;
    let expires_at = Utc::now().timestamp() + state.auth.ttl_secs() as i64;

    Ok(Json(ApiResponse::ok(LoginResponse {
        token,
        role: user.role.as_str().to_string(),
        tenant_id: user.tenant_id,
        expires_at,
    })))
}

/// `GET /api/v1/auth/userinfo` — the caller's profile, rebuilt from the JWT
/// (`docs/interfaces.md` §5.2). The username is looked up by subject; if the
/// user row is gone, the subject id is returned so the session still resolves.
pub async fn userinfo(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<UserInfoResponse> {
    let username = match &ctx.user_id {
        Some(id) => state
            .users
            .get(id)
            .await?
            .map(|user| user.username)
            .unwrap_or_else(|| id.clone()),
        None => String::new(),
    };

    Ok(Json(ApiResponse::ok(UserInfoResponse {
        username,
        role: ctx.role.as_str().to_string(),
        tenant_id: ctx.tenant_id.clone(),
        datasource_ids: ctx.datasource_ids.clone(),
    })))
}
