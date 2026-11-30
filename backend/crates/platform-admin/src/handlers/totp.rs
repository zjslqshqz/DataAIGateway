//! Self-service TOTP management (`/api/v1/auth/totp*`, `docs/interfaces.md` §51).
//!
//! Every endpoint requires a normal session. Sensitive changes re-authenticate:
//! `setup` needs the password, `disable` needs the password **and** a current
//! code. Failures are `400` (never `401`) so the SPA does not treat them as an
//! expired session.

use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use platform_auth::{totp, verify_password};
use platform_core::{PlatformError, TenantContext};
use platform_datasource::{parse_credential_ref, CredentialRef, USER_TOTP_SCOPE};
use platform_storage::User;
use secrecy::ExposeSecret;

use crate::dto::{
    TotpActivateRequest, TotpDisableRequest, TotpSetupRequest, TotpSetupResponse,
    TotpStatusResponse,
};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Pending-secret lifetime (§51.2).
pub const PENDING_TTL_SECS: i64 = 600;

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 400,
        code: 400,
        message: message.into(),
        ..ApiError::default()
    }
}

fn conflict(message: impl Into<String>) -> ApiError {
    PlatformError::Conflict(message.into()).into()
}

async fn current_user(state: &AdminState, ctx: &TenantContext) -> Result<User, ApiError> {
    let id = ctx
        .user_id
        .as_deref()
        .ok_or_else(|| ApiError::from(PlatformError::Unauthorized))?;
    state
        .users
        .get(id)
        .await?
        .filter(|user| user.tenant_id == ctx.tenant_id)
        .ok_or_else(|| ApiError::from(PlatformError::Unauthorized))
}

/// Decrypt a stored TOTP envelope back to the raw secret bytes.
fn decrypt_secret(
    state: &AdminState,
    user_id: &str,
    secret_enc: &str,
) -> Result<Vec<u8>, ApiError> {
    let value: serde_json::Value = serde_json::from_str(secret_enc)
        .map_err(|_| PlatformError::Internal("invalid TOTP secret envelope".into()))?;
    let reference: CredentialRef = parse_credential_ref(&value)?;
    let plaintext = state
        .cipher
        .decrypt_scoped(USER_TOTP_SCOPE, user_id, &reference)
        .map_err(|e| {
            tracing::error!(user = %user_id, error = %e, "TOTP secret could not be decrypted");
            PlatformError::Internal("TOTP secret could not be decrypted".into())
        })?;
    Ok(totp::base32_decode(plaintext.expose_secret())
        .map_err(|_| PlatformError::Internal("stored TOTP secret is not base32".into()))?)
}

/// `GET /api/v1/auth/totp/status`.
pub async fn status(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<TotpStatusResponse> {
    let user = current_user(&state, &ctx).await?;
    let status = state
        .users
        .totp_status(&user.tenant_id, &user.id)
        .await?
        .ok_or_else(|| ApiError::from(PlatformError::Unauthorized))?;
    Ok(Json(ApiResponse::ok(TotpStatusResponse {
        enabled: status.enabled,
        pending: status.pending,
    })))
}

/// `POST /api/v1/auth/totp/setup` — re-authenticate and mint a pending secret.
pub async fn setup(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<TotpSetupRequest>,
) -> ApiResult<TotpSetupResponse> {
    let user = current_user(&state, &ctx).await?;
    verify_password(&req.password, &user.password_hash)
        .map_err(|_| bad_request("invalid password"))?;
    if user.totp_enabled {
        return Err(conflict("two-step login is already enabled"));
    }

    let secret = totp::generate_secret();
    let secret_b32 = totp::base32_encode(&secret);
    let reference = state
        .cipher
        .encrypt_scoped(USER_TOTP_SCOPE, &user.id, &secret_b32)?;
    let stored = serde_json::to_string(&reference)
        .map_err(|e| PlatformError::Internal(format!("failed to serialize TOTP secret: {e}")))?;
    if !state
        .users
        .set_totp_pending(&user.tenant_id, &user.id, &stored)
        .await?
    {
        return Err(conflict("two-step login is already enabled"));
    }

    Ok(Json(ApiResponse::ok(TotpSetupResponse {
        otpauth_url: totp::otpauth_url(&user.tenant_id, &user.username, &secret_b32),
        secret: secret_b32,
        expires_at: Utc::now().timestamp() + PENDING_TTL_SECS,
    })))
}

/// `POST /api/v1/auth/totp/activate` — prove possession and enable.
pub async fn activate(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<TotpActivateRequest>,
) -> Result<StatusCode, ApiError> {
    let user = current_user(&state, &ctx).await?;
    if user.totp_enabled {
        return Err(conflict("two-step login is already enabled"));
    }
    let status = state
        .users
        .totp_status(&user.tenant_id, &user.id)
        .await?
        .ok_or_else(|| ApiError::from(PlatformError::Unauthorized))?;
    if !status.pending {
        return Err(bad_request("no pending two-step setup, or it has expired"));
    }
    let stored = state
        .users
        .get_totp_secret(&user.tenant_id, &user.id)
        .await?
        .ok_or_else(|| bad_request("no pending two-step setup, or it has expired"))?;
    let secret = decrypt_secret(&state, &user.id, &stored.secret_enc)?;
    let now = Utc::now().timestamp().max(0) as u64;
    if totp::verify(&secret, &req.code, now).is_none() {
        return Err(bad_request("invalid verification code"));
    }
    if !state.users.activate_totp(&user.tenant_id, &user.id).await? {
        return Err(bad_request("the setup expired; start again"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/auth/totp/disable` — password + current code.
pub async fn disable(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<TotpDisableRequest>,
) -> Result<StatusCode, ApiError> {
    let user = current_user(&state, &ctx).await?;
    if !user.totp_enabled {
        return Err(conflict("two-step login is not enabled"));
    }
    verify_password(&req.password, &user.password_hash)
        .map_err(|_| bad_request("invalid password"))?;
    let stored = state
        .users
        .get_totp_secret(&user.tenant_id, &user.id)
        .await?
        .filter(|secret| secret.enabled)
        .ok_or_else(|| PlatformError::Internal("TOTP is enabled but no secret is stored".into()))?;
    let secret = decrypt_secret(&state, &user.id, &stored.secret_enc)?;
    let now = Utc::now().timestamp().max(0) as u64;
    if totp::verify(&secret, &req.code, now).is_none() {
        return Err(bad_request("invalid verification code"));
    }
    state
        .users
        .clear_totp(&user.tenant_id, &user.id, false)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
