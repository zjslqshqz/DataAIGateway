//! Tenant management handlers (`/api/v1/tenants*`, `docs/interfaces.md` §5.4).
//!
//! Tenants are a **platform-scoped** resource, unlike every other admin
//! endpoint (which is confined to the caller's tenant). Two guards apply: the
//! `tenant:manage` check (§5.4 / §11.1) and a default-tenant check, so one
//! tenant's admin cannot enumerate or mutate every other tenant. The `403`
//! branch is **reachable since BE1** — multi-tenant login lets a non-default
//! tenant's admin in, but the platform-operator guard still keeps them out of
//! tenant management. Deletion never cascades: a tenant that still owns rows is
//! reported as `409`.

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::{NewTenant, Tenant};

use crate::dto::{
    is_valid_tenant_id, normalize_paging, CreateTenantRequest, TenantListQuery, UpdateTenantRequest,
};
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::state::AdminState;

/// A `409` for a business-rule conflict (§5.4), via the shared error variant.
fn conflict(message: impl Into<String>) -> ApiError {
    PlatformError::Conflict(message.into()).into()
}

/// A `404` for an unknown tenant (§5.4).
fn not_found(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 404,
        code: 404,
        message: message.into(),
    }
}

/// True when the storage error is a Postgres unique-constraint violation
/// (`23505`) — the duplicate-id race the pre-check cannot fully cover.
fn is_duplicate(err: &PlatformError) -> bool {
    matches!(
        err,
        PlatformError::DatabaseError(sqlx::Error::Database(db))
            if db.code().as_deref() == Some("23505")
    )
}

/// Admin **of the default tenant** — the platform-operator rule (§5.4).
///
/// The capability is `tenant:manage` (§5.4 / §11.1): admin-only in the fallback
/// matrix, but grantable/narrowable per tenant via `role_grants`. The extra
/// default-tenant check is what makes this platform-scoped rather than
/// tenant-scoped.
///
/// `default_tenant` is the existing [`AdminState`] field `auth/login` already
/// resolves against, so this is a first-class concept, not a hard-coded string.
fn authorize_operator(state: &AdminState, ctx: &TenantContext) -> Result<(), ApiError> {
    state.authorize(ctx, Permission::TenantManage)?;
    if ctx.tenant_id == state.default_tenant {
        Ok(())
    } else {
        Err(PlatformError::Forbidden.into())
    }
}

/// `GET /api/v1/tenants` — every tenant, paginated (§2).
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(params): Query<TenantListQuery>,
) -> ApiResult<PageResult<Tenant>> {
    authorize_operator(&state, &ctx)?;
    let (page, page_size, offset) = normalize_paging(params.page, params.page_size);

    let items = state
        .tenants
        .list_page(i64::from(page_size), offset)
        .await?;
    let total = state.tenants.count().await?;

    Ok(Json(ApiResponse::ok(PageResult::new(
        items,
        u64::try_from(total).unwrap_or(0),
        page,
        page_size,
    ))))
}

/// `POST /api/v1/tenants` — create a tenant.
pub async fn create(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<CreateTenantRequest>,
) -> ApiResult<Tenant> {
    authorize_operator(&state, &ctx)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("`name` must not be empty"));
    }

    let id = match req.id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => {
            if !is_valid_tenant_id(id) {
                return Err(ApiError::bad_request(
                    "`id` must be 1-64 characters of [A-Za-z0-9_-]",
                ));
            }
            id.to_string()
        }
        _ => uuid::Uuid::new_v4().to_string(),
    };

    if state.tenants.get(&id).await?.is_some() {
        return Err(conflict(format!("tenant `{id}` already exists")));
    }

    let tenant = match state.tenants.create(NewTenant::new(id.clone(), name)).await {
        Ok(tenant) => tenant,
        // A concurrent create slipped past the pre-check — still a 409.
        Err(err) if is_duplicate(&err) => {
            return Err(conflict(format!("tenant `{id}` already exists")))
        }
        Err(err) => return Err(err.into()),
    };

    Ok(Json(ApiResponse::ok(tenant)))
}

/// `GET /api/v1/tenants/{id}` — a single tenant.
pub async fn get(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<Tenant> {
    authorize_operator(&state, &ctx)?;

    state
        .tenants
        .get(&id)
        .await?
        .map(|tenant| Json(ApiResponse::ok(tenant)))
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))
}

/// `PATCH /api/v1/tenants/{id}` — rename a tenant.
pub async fn update(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<UpdateTenantRequest>,
) -> ApiResult<Tenant> {
    authorize_operator(&state, &ctx)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("`name` must not be empty"));
    }

    if !state.tenants.update_name(&id, name).await? {
        return Err(not_found(format!("tenant `{id}` not found")));
    }
    let tenant = state
        .tenants
        .get(&id)
        .await?
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;
    Ok(Json(ApiResponse::ok(tenant)))
}

/// `DELETE /api/v1/tenants/{id}` — delete an **empty** tenant (§5.4).
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    authorize_operator(&state, &ctx)?;

    if id == state.default_tenant {
        return Err(conflict("the default tenant cannot be deleted"));
    }

    // `delete_if_empty` yields `Err(Conflict)` → 409 when the tenant still owns
    // rows, and `false` when it does not exist.
    if state.tenants.delete_if_empty(&id).await? {
        Ok(Json(ApiResponse::ok(())))
    } else {
        Err(not_found(format!("tenant `{id}` not found")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_and_not_found_carry_expected_status() {
        let c = conflict("default tenant cannot be deleted");
        assert_eq!((c.status, c.code), (409, 409));
        assert!(c.message.contains("default"));

        let n = not_found("tenant `acme` not found");
        assert_eq!((n.status, n.code), (404, 404));
    }

    #[test]
    fn unique_violation_is_detected_by_sqlstate() {
        // Negative / non-DB paths only — a real `sqlx::Error::Database` cannot
        // be constructed here (mirrors `handlers::users`).
        assert!(!is_duplicate(&PlatformError::Internal("nope".into())));
        assert!(!is_duplicate(&PlatformError::BadRequest("nope".into())));
    }
}
