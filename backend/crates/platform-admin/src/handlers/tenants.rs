//! Tenant management handlers (`/api/v1/tenants*`, `docs/interfaces.md` §5.4).
//!
//! Tenants are a **platform-scoped** resource, unlike every other admin
//! endpoint (which is confined to the caller's tenant). Two guards apply: the
//! `tenant:manage` check (§5.4 / §11.1) and a default-tenant check, so one
//! tenant's admin cannot enumerate or mutate every other tenant. The `403`
//! branch is **reachable since BE1** — multi-tenant login lets a non-default
//! tenant's admin in, but the platform-operator guard still keeps them out of
//! tenant management.
//!
//! Deletion has two channels (§5.4 / §5.4.1). Without `cascade` a tenant that
//! still owns rows is `409` (unchanged). With `cascade=true&confirm=<id>` an
//! operator may delete a non-empty tenant: its audit history is archived to CSV
//! **first**, then every dependent table is cleared in one transaction, and the
//! tenant's data-source handles are dropped from the live registry.

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_storage::{
    ArchiveWriter, AuditRepo, DataSourceFilter, NewAdminChange, NewTenant, Tenant,
    TenantCascadeCounts, TenantSort,
};
use serde::Serialize;
use serde_json::json;
use tracing::warn;

use crate::dto::{
    is_valid_tenant_id, normalize_paging, parse_sort, CreateTenantRequest, DeleteTenantQuery,
    TenantListQuery, UpdateTenantRequest,
};
use crate::handlers::admin_changes::record_change;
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
        ..ApiError::default()
    }
}

/// §22.8 snapshot: id + name only (no members, no counts).
fn tenant_snapshot(tenant: &Tenant) -> serde_json::Value {
    json!({ "id": tenant.id, "name": tenant.name })
}

/// Record a tenant deletion — irreversible on both the empty and cascade paths.
async fn record_tenant_delete(state: &AdminState, ctx: &TenantContext, tenant: &Tenant) {
    record_change(
        state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "tenant.delete")
            .with_actor(ctx.user_id.clone())
            .with_target(&tenant.id)
            .with_before(tenant_snapshot(tenant)),
    )
    .await;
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
pub(crate) fn authorize_operator(state: &AdminState, ctx: &TenantContext) -> Result<(), ApiError> {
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
    let sort = parse_sort(
        params.sort_by.as_deref(),
        params.order.as_deref(),
        TenantSort::WHITELIST,
    )?;

    let items = state
        .tenants
        .list_page(sort, i64::from(page_size), offset)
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

    // §22.8: creating a tenant is auditable but not reversible — "undo create"
    // would mean deleting a tenant, which is a cascade operation of its own.
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "tenant.create")
            .with_actor(ctx.user_id.clone())
            .with_target(&tenant.id)
            .with_after(tenant_snapshot(&tenant)),
    )
    .await;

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

    let previous = state
        .tenants
        .get(&id)
        .await?
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;
    if !state.tenants.update_name(&id, name).await? {
        return Err(not_found(format!("tenant `{id}` not found")));
    }
    let tenant = state
        .tenants
        .get(&id)
        .await?
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "tenant.update")
            .with_actor(ctx.user_id.clone())
            .with_target(&tenant.id)
            .with_before(tenant_snapshot(&previous))
            .with_after(tenant_snapshot(&tenant))
            .reversible(true),
    )
    .await;
    Ok(Json(ApiResponse::ok(tenant)))
}

/// Rows per archive batch (§5.4.1): a tenant with a long audit history is
/// streamed to CSV instead of being materialised in memory all at once.
const ARCHIVE_BATCH: i64 = 500;

/// `data` of a successful cascade delete (§5.4.1, expanded by §5.4.2 on 2026-11-09).
#[derive(Debug, Serialize)]
pub struct CascadeDeleteResult {
    pub tenant_id: String,
    /// Where the tenant's audit history was written before deletion.
    pub archive: CascadeArchive,
    /// Per-table delete counts, keyed by table name.
    pub deleted: TenantCascadeCounts,
}

/// The archived audit file: `rows` equals `deleted.audit_logs`.
#[derive(Debug, Serialize)]
pub struct CascadeArchive {
    pub path: String,
    pub rows: u64,
}

/// The second confirmation for a destructive delete: `confirm` must repeat the
/// tenant id **exactly** (§5.4.1). Missing or different ⇒ `400`.
fn confirm_matches(id: &str, confirm: Option<&str>) -> bool {
    confirm == Some(id)
}

/// Stream **all** audit rows of `tenant_id` into one CSV, oldest first, and
/// return its path plus the number of archived rows.
///
/// Reuses [`ArchiveWriter`], so the column order is the frozen §17.2 header. A
/// per-tenant subdirectory is used so a cascade never overwrites the retention
/// task's `audit-archive-*.csv` file in the same directory. Failure to create or
/// write the file aborts the whole cascade — the caller deletes nothing.
async fn archive_tenant_audit(
    repo: &AuditRepo,
    archive_dir: &str,
    tenant_id: &str,
) -> Result<(String, u64), ApiError> {
    // Tenant ids come from the DB (older CLI-created ids need not match the
    // §5.4 charset), so sanitise before using one as a directory name.
    let safe: String = tenant_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = std::path::Path::new(archive_dir).join(format!("tenant-{safe}"));

    // The file is created even when the tenant has no audit rows: the header is
    // then the evidence that nothing was lost.
    let mut writer = ArchiveWriter::create(&dir)?;
    let mut after_id = 0_i64;
    let mut rows = 0_u64;
    loop {
        let batch = repo
            .fetch_all_for_tenant(tenant_id, ARCHIVE_BATCH, after_id)
            .await?;
        if batch.is_empty() {
            break;
        }
        after_id = batch[batch.len() - 1].id;
        writer.append(&batch)?;
        rows += batch.len() as u64;
        if (batch.len() as i64) < ARCHIVE_BATCH {
            break;
        }
    }
    Ok((writer.path().to_string_lossy().into_owned(), rows))
}

/// `DELETE /api/v1/tenants/{id}` — delete a tenant (§5.4 / §5.4.1).
///
/// Without `cascade` the original rule stands: only an **empty** tenant can be
/// deleted, otherwise `409`. With `cascade=true&confirm=<id>` the tenant and all
/// of its rows are deleted; the audit history is archived first.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Query(params): Query<DeleteTenantQuery>,
) -> ApiResult<Option<CascadeDeleteResult>> {
    authorize_operator(&state, &ctx)?;

    if id == state.default_tenant {
        return Err(conflict("the default tenant cannot be deleted"));
    }

    if !params.cascade.unwrap_or(false) {
        // §22.8 needs the row for the change log; "not found" stays a 404.
        let tenant = state
            .tenants
            .get(&id)
            .await?
            .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;
        // `delete_if_empty` yields `Err(Conflict)` → 409 when the tenant still
        // owns rows, and `false` when it does not exist.
        if state.tenants.delete_if_empty(&id).await? {
            record_tenant_delete(&state, &ctx, &tenant).await;
            return Ok(Json(ApiResponse::ok(None)));
        }
        return Err(not_found(format!("tenant `{id}` not found")));
    }

    if !confirm_matches(&id, params.confirm.as_deref()) {
        return Err(ApiError::bad_request(
            "cascade delete requires `confirm` to repeat the tenant id exactly",
        ));
    }

    // Hot config, not the startup snapshot: an operator can set the archive
    // directory without restarting the process (§5.4.1).
    let archive_dir = state.hot.current().audit.archive_dir.trim().to_string();
    if archive_dir.is_empty() {
        return Err(conflict(
            "audit.archive_dir is empty; configure it before cascading a tenant delete",
        ));
    }

    // Snapshot for the change log (§22.8); a missing row is a 404, checked after
    // the cheap 400/409 guards so they never touch storage.
    let tenant = state
        .tenants
        .get(&id)
        .await?
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;

    // Snapshot the tenant's data-source ids *before* the delete: the registry is
    // keyed by id across all tenants, so only these handles may be removed.
    let datasource_ids: Vec<String> = state
        .datasources
        .list_by_tenant(&id, &DataSourceFilter::default())
        .await?
        .into_iter()
        .map(|ds| ds.id)
        .collect();

    // Archive first: a failed write returns here and nothing is deleted.
    let (archive_path, archived_rows) =
        archive_tenant_audit(&state.audit, &archive_dir, &id).await?;

    let counts = state
        .tenants
        .delete_cascade(&id)
        .await?
        .ok_or_else(|| not_found(format!("tenant `{id}` not found")))?;

    // The rows are gone, so the live pools would only serve a phantom tenant.
    for datasource_id in &datasource_ids {
        state.registry.remove(datasource_id);
    }

    // Audit trail by design: no new table (§5.4.1). Warn-level so it survives
    // normal log filtering.
    warn!(
        tenant = %id,
        caller = ctx.user_id.as_deref().unwrap_or("-"),
        archived_rows,
        archive = %archive_path,
        deleted = ?counts,
        "tenant cascade delete"
    );

    record_tenant_delete(&state, &ctx, &tenant).await;

    Ok(Json(ApiResponse::ok(Some(CascadeDeleteResult {
        tenant_id: id,
        archive: CascadeArchive {
            path: archive_path,
            rows: archived_rows,
        },
        deleted: counts,
    }))))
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

    /// §5.4.1: `confirm` must repeat the id exactly — no trimming, no case
    /// folding, and a missing value is a `400`, never an implicit approval.
    #[test]
    fn cascade_confirm_must_repeat_id_exactly() {
        assert!(confirm_matches("acme", Some("acme")));
        assert!(!confirm_matches("acme", None));
        assert!(!confirm_matches("acme", Some("")));
        assert!(!confirm_matches("acme", Some("Acme")));
        assert!(!confirm_matches("acme", Some(" acme")));
        assert!(!confirm_matches("acme", Some("acme-2")));
    }

    /// The cascade payload is frozen by §5.4.1: `tenant_id`, `archive.path`,
    /// `archive.rows`, and one count per table under `deleted`.
    #[test]
    fn cascade_result_serializes_frozen_shape() {
        let result = CascadeDeleteResult {
            tenant_id: "acme".into(),
            archive: CascadeArchive {
                path: "/var/archive/tenant-acme/audit-archive-20261027T000000Z.csv".into(),
                rows: 2,
            },
            deleted: TenantCascadeCounts {
                audit_logs: 2,
                datasources: 1,
                users: 3,
                tenants: 1,
                ..TenantCascadeCounts::default()
            },
        };
        let json = serde_json::to_value(&result).expect("result should serialize");
        assert_eq!(json["tenant_id"], "acme");
        assert_eq!(json["archive"]["rows"], 2);
        assert!(json["archive"]["path"]
            .as_str()
            .is_some_and(|p| p.ends_with(".csv")));
        assert_eq!(json["deleted"]["audit_logs"], 2);
        assert_eq!(json["deleted"]["tool_policies"], 0);
    }
}
