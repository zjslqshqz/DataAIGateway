//! Support access — time-boxed read-only cross-tenant windows (`interfaces.md` §30).
//!
//! Opening is an audited operator action (`authorize_operator`, the same guard as
//! §5.4 / §29). Enforcement lives in the auth middleware, not here: these handlers
//! only manage the window rows.

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use platform_core::{PlatformError, TenantContext};
use platform_storage::{NewSupportSession, SupportSessionRepo};
use serde_json::json;

use crate::dto::{OpenSupportSessionRequest, SupportSessionDto};
use crate::handlers::admin_changes::record_change;
use crate::handlers::tenants::authorize_operator;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;
use platform_storage::NewAdminChange;

/// Shortest reason accepted (§30.2). A window nobody can explain afterwards is
/// the same as no audit trail at all.
const MIN_REASON: usize = 8;
const MAX_REASON: usize = 200;
/// Window bounds in seconds (§30.2).
const DEFAULT_TTL_SECS: i64 = 900;
const MIN_TTL_SECS: i64 = 60;
const MAX_TTL_SECS: i64 = 3600;

pub const ACTION_OPEN: &str = "support.open";
pub const ACTION_CLOSE: &str = "support.close";

fn repo(state: &AdminState) -> Result<&SupportSessionRepo, ApiError> {
    state.support_sessions.as_ref().ok_or_else(|| ApiError {
        status: 500,
        code: 500,
        message: "support sessions are not configured on this server".to_string(),
        ..ApiError::default()
    })
}

/// `POST /api/v1/platform/support-sessions` — open a window (§30.2).
pub async fn open(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<OpenSupportSessionRequest>,
) -> ApiResult<SupportSessionDto> {
    authorize_operator(&state, &ctx)?;

    let target = req.tenant_id.trim();
    if target.is_empty() {
        return Err(ApiError::bad_request("`tenant_id` must not be empty"));
    }
    // Tenant ids are already listable by an operator (§5.4), so a 400 here is
    // not an existence probe.
    if state.tenants.get(target).await?.is_none() {
        return Err(ApiError::bad_request(format!("unknown tenant `{target}`")));
    }

    let reason = req.reason.trim();
    let reason_len = reason.chars().count();
    if !(MIN_REASON..=MAX_REASON).contains(&reason_len) {
        return Err(ApiError::bad_request(format!(
            "`reason` must be {MIN_REASON}..={MAX_REASON} characters"
        )));
    }

    let ttl_secs = req.ttl_secs.unwrap_or(DEFAULT_TTL_SECS);
    if !(MIN_TTL_SECS..=MAX_TTL_SECS).contains(&ttl_secs) {
        return Err(ApiError::bad_request(format!(
            "`ttl_secs` must be {MIN_TTL_SECS}..={MAX_TTL_SECS}"
        )));
    }

    let actor = ctx
        .user_id
        .clone()
        .ok_or_else(|| ApiError::from(PlatformError::Forbidden))?;

    let row = repo(&state)?
        .create(&NewSupportSession {
            actor_user_id: actor,
            actor_tenant: ctx.tenant_id.clone(),
            target_tenant: target.to_string(),
            reason: reason.to_string(),
            ttl_secs,
        })
        .await?;

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), ACTION_OPEN)
            .with_actor(ctx.user_id.clone())
            .with_target(&row.target_tenant)
            .with_after(json!({
                "target_tenant": row.target_tenant,
                "reason": row.reason,
                "ttl_secs": ttl_secs,
                "expires_at": row.expires_at,
            })),
    )
    .await;

    Ok(Json(ApiResponse::ok(SupportSessionDto::from(row))))
}

/// `GET /api/v1/platform/support-sessions` — the caller's live windows (§30.2).
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<SupportSessionDto>> {
    authorize_operator(&state, &ctx)?;
    let actor = ctx
        .user_id
        .as_deref()
        .ok_or_else(|| ApiError::from(PlatformError::Forbidden))?;
    let rows = repo(&state)?.list_active(actor).await?;
    Ok(Json(ApiResponse::ok(
        rows.into_iter().map(SupportSessionDto::from).collect(),
    )))
}

/// `DELETE /api/v1/platform/support-sessions/{id}` — close early (§30.2).
///
/// Called **without** `X-Support-Session`: an unheadered request keeps the
/// caller's own tenant, so the operator guard passes as usual.
pub async fn close(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    authorize_operator(&state, &ctx)?;
    let actor = ctx
        .user_id
        .clone()
        .ok_or_else(|| ApiError::from(PlatformError::Forbidden))?;

    let Some(row) = repo(&state)?.revoke(&id, &actor).await? else {
        return Err(ApiError {
            status: 404,
            code: 404,
            message: format!("support session `{id}` not found"),
            ..ApiError::default()
        });
    };

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), ACTION_CLOSE)
            .with_actor(ctx.user_id.clone())
            .with_target(&row.target_tenant)
            .with_after(json!({
                "target_tenant": row.target_tenant,
                "revoked": true,
            })),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}
