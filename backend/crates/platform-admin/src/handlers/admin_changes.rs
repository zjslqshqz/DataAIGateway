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
use platform_core::{DataSourceStatus, DatabaseType, Permission, Role, TenantContext, ToolPolicy};
use platform_storage::user::UserMutation;
use platform_storage::{AdminChangeQuery, NewAdminChange, NewToolPolicy};
use serde_json::{json, Value};

use crate::dto::{normalize_paging, AdminChangeQueryParams, GrantDto};
use crate::handlers::datasource::register_record;
use crate::handlers::mcp::refresh_policies;
use crate::handlers::roles::refresh_grants;
use crate::handlers::tenants::authorize_operator;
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
        ..ApiError::default()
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
        "datasource.update" => {
            state.authorize(&ctx, Permission::DatasourceWrite)?;
            let mut record = tenant_data_source(&state, &ctx, &target).await?;
            let before = change
                .before
                .as_ref()
                .ok_or_else(|| bad_request("stored change has no previous data source"))?;
            apply_snapshot(&mut record, before)?;
            if !state.datasources.update(&record).await? {
                return Err(not_found(format!("data source `{target}` not found")));
            }
            sync_pool(&state, &record).await;
        }
        "datasource.status" => {
            state.authorize(&ctx, Permission::DatasourceWrite)?;
            let before = change
                .before
                .as_ref()
                .ok_or_else(|| bad_request("stored change has no previous status"))?;
            let status: DataSourceStatus =
                serde_json::from_value(before.get("status").cloned().unwrap_or(Value::Null))
                    .map_err(|_| bad_request("stored change has no previous status"))?;
            tenant_data_source(&state, &ctx, &target).await?;
            if !state.datasources.set_status(&target, status).await? {
                return Err(not_found(format!("data source `{target}` not found")));
            }
            if let Some(record) = state.datasources.get(&target).await? {
                sync_pool(&state, &record).await;
            }
        }
        "tool_policy.update" => {
            state.authorize(&ctx, Permission::SettingsManage)?;
            let before = change
                .before
                .as_ref()
                .ok_or_else(|| bad_request("stored change has no previous policy"))?;
            let datasource_id = before
                .get("datasource_id")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("stored change has no data source"))?;
            let tool = before
                .get("tool")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("stored change has no tool name"))?;
            let previous = before.get("policy").cloned().unwrap_or(Value::Null);
            tenant_data_source(&state, &ctx, datasource_id).await?;
            if previous.is_null() {
                state
                    .tool_policies
                    .delete(&ctx.tenant_id, datasource_id, tool)
                    .await?;
            } else {
                let policy: ToolPolicy = serde_json::from_value(previous)
                    .map_err(|_| bad_request("stored change has malformed policy"))?;
                state
                    .tool_policies
                    .upsert(&NewToolPolicy::new(
                        &ctx.tenant_id,
                        datasource_id,
                        tool,
                        policy,
                    ))
                    .await?;
            }
            refresh_policies(&state).await?;
        }
        "tenant.update" => {
            authorize_operator(&state, &ctx)?;
            let before = change
                .before
                .as_ref()
                .ok_or_else(|| bad_request("stored change has no previous tenant"))?;
            let name = before
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("stored change has no previous tenant name"))?;
            if !state.tenants.update_name(&target, name).await? {
                return Err(not_found(format!("tenant `{target}` not found")));
            }
        }
        "api_key.create" => {
            state.authorize(&ctx, Permission::SettingsManage)?;
            if state
                .api_keys
                .get_in_tenant(&ctx.tenant_id, &target)
                .await?
                .is_none()
            {
                return Err(not_found(format!("api key `{target}` not found")));
            }
            // Revoking is the only available undo: the plaintext is gone forever,
            // so the key must not silently stay usable (§22.8).
            if !state
                .api_keys
                .revoke_in_tenant(&ctx.tenant_id, &target)
                .await?
            {
                return Err(not_found(format!("api key `{target}` not found")));
            }
        }
        "mcp_external.create" => {
            state.authorize(&ctx, Permission::DatasourceWrite)?;
            let missing = || not_found(format!("external target `{target}` not found"));
            match state.external.get(&target).await? {
                Some(existing) if existing.tenant_id == ctx.tenant_id => {}
                _ => return Err(missing()),
            }
            if !state.external.delete(&target).await? {
                return Err(missing());
            }
            state.refresh_federation().await;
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

/// Fetch a data source that belongs to the caller's tenant (§15.1: a
/// cross-tenant id is indistinguishable from an unknown one).
async fn tenant_data_source(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<platform_storage::DataSourceRecord, ApiError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(record),
        _ => Err(not_found(format!("data source `{id}` not found"))),
    }
}

/// Re-align the live pool with the row's status (enable ⇒ register, else drop).
async fn sync_pool(state: &AdminState, record: &platform_storage::DataSourceRecord) {
    match record.status {
        DataSourceStatus::Enabled => register_record(state, record).await,
        _ => {
            state.registry.remove(&record.id);
        }
    }
}

/// §22.7 snapshot fields. Credentials are deliberately absent: a rollback keeps
/// whatever credential the row currently holds.
#[derive(serde::Deserialize)]
struct DataSourceSnapshot {
    name: String,
    db_type: DatabaseType,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<i32>,
    #[serde(default)]
    database: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default = "empty_object")]
    pool_config: Value,
    #[serde(default)]
    readonly: bool,
    #[serde(default)]
    write_enabled: bool,
    #[serde(default)]
    allowed_schemas: Vec<String>,
    status: DataSourceStatus,
}

fn empty_object() -> Value {
    json!({})
}

/// Overwrite the non-credential fields of `record` from a stored snapshot.
fn apply_snapshot(
    record: &mut platform_storage::DataSourceRecord,
    before: &Value,
) -> Result<(), ApiError> {
    let snapshot: DataSourceSnapshot = serde_json::from_value(before.clone())
        .map_err(|_| bad_request("stored change has a malformed data source snapshot"))?;
    record.name = snapshot.name;
    record.db_type = snapshot.db_type;
    record.host = snapshot.host;
    record.port = snapshot.port;
    record.database = snapshot.database;
    record.username = snapshot.username;
    record.pool_config = snapshot.pool_config;
    record.readonly = snapshot.readonly;
    record.write_enabled = snapshot.write_enabled;
    record.allowed_schemas = snapshot.allowed_schemas;
    record.status = snapshot.status;
    Ok(())
}
