//! System-settings handlers (`/api/v1/settings`, BE-15).
//!
//! Reading and writing settings is admin-only (spec §BE-08 permission matrix).
//! Unknown keys and malformed values are rejected as HTTP 400 *before* touching
//! storage (`docs/interfaces.md` §5.1): platform-core can only express these as
//! `PlatformError::Config`, which maps to 500, so we raise an explicit 400.

use axum::extract::{Extension, State};
use axum::Json;
use platform_core::{Permission, TenantContext};
use platform_storage::{is_managed_key, NewAdminChange};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::dto::SettingsUpdateRequest;
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// `GET /api/v1/settings` — all managed settings for the caller's tenant.
pub async fn get(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<BTreeMap<String, Value>> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    Ok(Json(ApiResponse::ok(
        state.settings.get_all(&ctx.tenant_id).await?,
    )))
}

/// `PUT /api/v1/settings` — upsert managed keys and hot-apply the ones that map
/// onto runtime configuration.
pub async fn update(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<SettingsUpdateRequest>,
) -> ApiResult<BTreeMap<String, Value>> {
    state.authorize(&ctx, Permission::SettingsManage)?;

    for key in req.settings.keys() {
        if !is_managed_key(key) {
            return Err(ApiError::bad_request(format!(
                "unknown setting key: `{key}`"
            )));
        }
    }

    // Snapshot the touched keys for the change log (A1): a key that did not
    // exist yet is recorded as `null` so a rollback can delete it again.
    let mut before: BTreeMap<String, Value> = BTreeMap::new();
    for key in req.settings.keys() {
        before.insert(
            key.clone(),
            state
                .settings
                .get(&ctx.tenant_id, key)
                .await?
                .unwrap_or(Value::Null),
        );
    }

    for (key, value) in &req.settings {
        state.settings.set(&ctx.tenant_id, key, value).await?;
    }
    apply_to_hot(&state, &req.settings)?;

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "settings.update")
            .with_actor(ctx.user_id.clone())
            .with_target("settings")
            .with_before(serde_json::to_value(&before).unwrap_or_else(|_| serde_json::json!({})))
            .with_after(
                serde_json::to_value(&req.settings).unwrap_or_else(|_| serde_json::json!({})),
            )
            .reversible(true),
    )
    .await;

    Ok(Json(ApiResponse::ok(
        state.settings.get_all(&ctx.tenant_id).await?,
    )))
}

/// Copy the subset of settings that map onto `AppConfig` into the hot-reload
/// handle. `rate_limit.global_qps` must remain > 0 (`AppConfig::validate`).
pub(crate) fn apply_to_hot(
    state: &AdminState,
    settings: &BTreeMap<String, Value>,
) -> Result<(), ApiError> {
    let mut cfg = (*state.hot.current()).clone();
    let mut changed = false;

    if let Some(value) = settings.get("rate_limit.global_qps") {
        let qps = value.as_u64().filter(|q| *q > 0).ok_or_else(|| {
            ApiError::bad_request("rate_limit.global_qps must be an integer greater than 0")
        })?;
        cfg.rate_limit.global_qps = qps as u32;
        changed = true;
    }

    if let Some(value) = settings.get("rate_limit.per_datasource_qps") {
        let qps = value.as_u64().ok_or_else(|| {
            ApiError::bad_request("rate_limit.per_datasource_qps must be a non-negative integer")
        })?;
        cfg.rate_limit.per_datasource_qps = qps as u32;
        changed = true;
    }

    if let Some(value) = settings.get("audit.enabled") {
        cfg.audit.enabled = value
            .as_bool()
            .ok_or_else(|| ApiError::bad_request("audit.enabled must be a boolean"))?;
        changed = true;
    }

    if changed {
        state.hot.store(cfg);
    }
    Ok(())
}
