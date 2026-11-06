//! API key management (`/api/v1/api-keys*`, interfaces §18.2).
//!
//! Admin-scoped (`settings:manage`) and strictly per-tenant: a key owned by
//! another tenant is indistinguishable from an unknown one (`404`). The
//! plaintext is returned exactly once — on creation — and never stored or
//! logged; only `platform_storage::hash_api_key` ever sees it again.

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use platform_core::{Permission, PlatformError, Role, TenantContext};
use platform_storage::{NewAdminChange, NewApiKey};
use serde_json::json;

use crate::dto::{ApiKeyDto, CreateApiKeyRequest, CreatedApiKey};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Upper bound on `name` (§18.2).
const NAME_MAX_CHARS: usize = 64;

/// Role ordering for the "cannot issue above yourself" rule (§18.2).
fn rank(role: Role) -> u8 {
    match role {
        Role::Viewer => 0,
        Role::Operator => 1,
        Role::Admin => 2,
    }
}

/// Reject a key more powerful than its issuer (§18.2). Pure, so the rule is
/// unit-tested and can be mutation-checked.
fn ensure_role_ceiling(issuer: Role, requested: Role) -> Result<(), PlatformError> {
    if rank(requested) > rank(issuer) {
        Err(PlatformError::Forbidden)
    } else {
        Ok(())
    }
}

fn not_found(id: &str) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: format!("api key `{id}` not found"),
        ..ApiError::default()
    }
}

/// `GET /api/v1/api-keys` — the caller tenant's keys, newest first.
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ApiKeyDto>> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let keys = state.api_keys.list_by_tenant(&ctx.tenant_id).await?;
    Ok(Json(ApiResponse::ok(
        keys.into_iter().map(ApiKeyDto::from_key).collect(),
    )))
}

/// `POST /api/v1/api-keys` — issue a key. The plaintext appears only here.
pub async fn create(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<CreateApiKeyRequest>,
) -> Result<(StatusCode, Json<ApiResponse<CreatedApiKey>>), ApiError> {
    state.authorize(&ctx, Permission::SettingsManage)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("`name` must not be empty"));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::bad_request(format!(
            "`name` must be at most {NAME_MAX_CHARS} characters"
        )));
    }

    let role = match req.role.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        Some(raw) => crate::dto::parse_role(raw)?,
        None => Role::Viewer,
    };
    // No self-escalation: a key can never be more powerful than its issuer.
    ensure_role_ceiling(ctx.role, role)?;

    // Every explicit data source must belong to the caller's tenant, otherwise a
    // key could be minted that points at another tenant's source.
    let datasource_ids = req.datasource_ids.unwrap_or_default();
    for id in &datasource_ids {
        let owned = state
            .datasources
            .get(id)
            .await?
            .map(|record| record.tenant_id == ctx.tenant_id)
            .unwrap_or(false);
        if !owned {
            return Err(ApiError::bad_request(format!(
                "data source `{id}` does not belong to this tenant"
            )));
        }
    }

    let created = state
        .api_keys
        .create(NewApiKey {
            tenant_id: ctx.tenant_id.clone(),
            name: name.to_string(),
            role,
            datasource_ids,
        })
        .await?;

    // §22.8: name / role / scope only — the plaintext and its hash never reach the
    // change log.
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "api_key.create")
            .with_actor(ctx.user_id.clone())
            .with_target(&created.key.id)
            .with_after(json!({
                "name": created.key.name,
                "role": created.key.role,
                "datasource_ids": created.key.datasource_ids,
            }))
            .reversible(true),
    )
    .await;

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(CreatedApiKey {
            key: ApiKeyDto::from_key(created.key),
            raw_key: created.raw_key,
        })),
    ))
}

/// `DELETE /api/v1/api-keys/{id}` — revoke. Idempotent within the tenant.
pub async fn revoke(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    let key = state
        .api_keys
        .get_in_tenant(&ctx.tenant_id, &id)
        .await?
        .ok_or_else(|| not_found(&id))?;
    if !state.api_keys.revoke_in_tenant(&ctx.tenant_id, &id).await? {
        return Err(not_found(&id));
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "api_key.revoke")
            .with_actor(ctx.user_id.clone())
            .with_target(&id)
            .with_before(json!({
                "name": key.name,
                "role": key.role,
                "revoked_at": key.revoked_at,
            }))
            .with_after(json!({ "revoked": true })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §18.2: a key may be equal to or weaker than its issuer, never stronger.
    #[test]
    fn cannot_issue_a_key_above_the_issuer() {
        assert!(ensure_role_ceiling(Role::Admin, Role::Admin).is_ok());
        assert!(ensure_role_ceiling(Role::Admin, Role::Viewer).is_ok());
        assert!(ensure_role_ceiling(Role::Operator, Role::Operator).is_ok());
        assert!(ensure_role_ceiling(Role::Operator, Role::Admin).is_err());
        assert!(ensure_role_ceiling(Role::Viewer, Role::Operator).is_err());
    }

    #[test]
    fn rank_orders_roles_monotonically() {
        assert!(rank(Role::Viewer) < rank(Role::Operator));
        assert!(rank(Role::Operator) < rank(Role::Admin));
    }
}
