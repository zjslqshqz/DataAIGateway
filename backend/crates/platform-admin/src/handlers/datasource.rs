//! Data-source CRUD handlers (`/api/v1/datasources`), including the connection
//! test endpoint and live health enrichment.
//!
//! Storage owns the row; `platform-datasource`'s registry owns the live pools.
//! Writes keep the two in sync (best effort): a data source that fails to open a
//! pool is still persisted, and its health simply reports `unhealthy`.

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use chrono::Utc;
use platform_core::{DataSourceStatus, HealthReport, PlatformError, TenantContext};
use platform_datasource::DataSourceRegistry;
use platform_storage::{DataSourceFilter, DataSourceRecord};
use serde_json::json;
use tracing::warn;

use super::authorize;
use crate::dto::{
    normalize_paging, DataSourceDto, DataSourceListQuery, DataSourceUpsertRequest,
    StatusPatchRequest,
};
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::spec::spec_from_record;
use crate::state::AdminState;

/// `GET /api/v1/datasources` — filter by type / status / keyword, paginated,
/// with live health for every registered source.
pub async fn list(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Query(q): Query<DataSourceListQuery>,
) -> ApiResult<PageResult<DataSourceDto>> {
    authorize(ctx.role.can_read_datasource())?;

    let filter = DataSourceFilter {
        db_type: q.db_type,
        status: q.status,
        keyword: q.keyword,
        limit: None,
        offset: None,
    };
    let all = state
        .datasources
        .list_by_tenant(&ctx.tenant_id, &filter)
        .await?;
    let total = all.len() as u64;

    let (page, page_size, offset) = normalize_paging(q.page, q.page_size);
    let mut items = Vec::new();
    for record in all
        .into_iter()
        .skip(offset as usize)
        .take(page_size as usize)
    {
        let health = health_for(&state, &record.id).await;
        items.push(DataSourceDto::from_record(record, health));
    }

    Ok(Json(ApiResponse::ok(PageResult::new(
        items, total, page, page_size,
    ))))
}

/// `POST /api/v1/datasources` — create a data source and open its pool.
pub async fn create(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<DataSourceUpsertRequest>,
) -> ApiResult<DataSourceDto> {
    authorize(ctx.role.can_write_datasource())?;
    req.validate_credential()?;

    // `save` is an upsert keyed on `id`: refuse to clobber a row owned by another
    // tenant (which would also silently move it between tenants).
    if let Some(existing) = state.datasources.get(&req.id).await? {
        if existing.tenant_id != ctx.tenant_id {
            return Err(PlatformError::Forbidden.into());
        }
    }

    let record = build_record(&ctx.tenant_id, req, DataSourceStatus::Enabled);
    state.datasources.save(&record).await?;
    register_record(&state, &record).await;

    Ok(Json(ApiResponse::ok(load_dto(&state, &record.id).await?)))
}

/// `GET /api/v1/datasources/:id` — detail with live health.
pub async fn get(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<DataSourceDto> {
    authorize(ctx.role.can_read_datasource())?;
    tenant_record(&state, &ctx, &id).await?;
    Ok(Json(ApiResponse::ok(load_dto(&state, &id).await?)))
}

/// `PUT /api/v1/datasources/:id` — full update (`:id` must match the body).
pub async fn update(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<DataSourceUpsertRequest>,
) -> ApiResult<DataSourceDto> {
    authorize(ctx.role.can_write_datasource())?;
    req.validate_credential()?;
    if req.id != id {
        return Err(ApiError::bad_request("path id does not match body id"));
    }

    let existing = tenant_record(&state, &ctx, &id).await?;
    let record = build_record(&ctx.tenant_id, req, existing.status);
    if !state.datasources.update(&record).await? {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    register_record(&state, &record).await;

    Ok(Json(ApiResponse::ok(load_dto(&state, &record.id).await?)))
}

/// `DELETE /api/v1/datasources/:id`.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    authorize(ctx.role.can_write_datasource())?;
    tenant_record(&state, &ctx, &id).await?;
    if !state.datasources.delete(&id).await? {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    state.registry.remove(&id);
    Ok(Json(ApiResponse::ok(())))
}

/// `PATCH /api/v1/datasources/:id` — enable / disable. Disabling drops the pool.
pub async fn set_status(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<StatusPatchRequest>,
) -> ApiResult<DataSourceDto> {
    authorize(ctx.role.can_write_datasource())?;
    let record = tenant_record(&state, &ctx, &id).await?;
    if !state.datasources.set_status(&id, req.status).await? {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    match req.status {
        DataSourceStatus::Enabled => register_record(&state, &record).await,
        _ => {
            state.registry.remove(&id);
        }
    }
    Ok(Json(ApiResponse::ok(load_dto(&state, &id).await?)))
}

/// `POST /api/v1/datasources/:id/test` — probe the connection and return the
/// real round-trip latency. Uses a throwaway registry so it never disturbs the
/// live pool; failures come back as an `unhealthy` report, not an HTTP error.
pub async fn test(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<HealthReport> {
    authorize(ctx.role.can_read_datasource())?;
    let record = tenant_record(&state, &ctx, &id).await?;
    let timeout = state.hot.current().mcp.query_timeout_secs;

    let report = match spec_from_record(&record, timeout) {
        Ok(spec) => {
            let probe = DataSourceRegistry::new();
            match probe
                .register_from_spec(&spec, state.resolver.as_ref())
                .await
            {
                Ok(_) => probe
                    .health_check(&id)
                    .await
                    .unwrap_or_else(|e| HealthReport::unhealthy(e.to_string())),
                Err(e) => HealthReport::unhealthy(e.to_string()),
            }
        }
        Err(e) => HealthReport::unhealthy(e.to_string()),
    };

    Ok(Json(ApiResponse::ok(report)))
}

// --- helpers ---------------------------------------------------------------

/// Build a persistable record from an upsert body.
fn build_record(
    tenant_id: &str,
    req: DataSourceUpsertRequest,
    status: DataSourceStatus,
) -> DataSourceRecord {
    let now = Utc::now();
    DataSourceRecord {
        id: req.id,
        tenant_id: tenant_id.to_string(),
        name: req.name,
        db_type: req.db_type,
        host: req.host,
        port: req.port,
        database: req.database,
        username: req.username,
        credential_ref: req.credential_ref,
        pool_config: req.pool_config.unwrap_or_else(|| json!({})),
        readonly: req.readonly,
        allowed_schemas: req.allowed_schemas,
        status,
        created_at: now,
        updated_at: now,
    }
}

/// Open (or reopen) the pool for `record`, logging rather than failing a write.
async fn register_record(state: &AdminState, record: &DataSourceRecord) {
    let timeout = state.hot.current().mcp.query_timeout_secs;
    match spec_from_record(record, timeout) {
        Ok(spec) => {
            state.registry.remove(&record.id);
            if let Err(e) = state
                .registry
                .register_from_spec(&spec, state.resolver.as_ref())
                .await
            {
                warn!(id = %record.id, error = %e, "data source pool could not be opened; health will report unhealthy");
            }
        }
        Err(e) => {
            warn!(id = %record.id, error = %e, "invalid credential reference; pool not registered")
        }
    }
}

/// Live health for a registered source, or `None` when it has no pool.
async fn health_for(state: &AdminState, id: &str) -> Option<HealthReport> {
    if state.registry.contains(id) {
        state.registry.health_check(id).await.ok()
    } else {
        None
    }
}

/// Fetch a row, 404-ing when it is missing or owned by another tenant.
async fn tenant_record(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, PlatformError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(record),
        _ => Err(PlatformError::DataSourceNotFound(id.to_string())),
    }
}

async fn load_dto(state: &AdminState, id: &str) -> Result<DataSourceDto, PlatformError> {
    let record = state
        .datasources
        .get(id)
        .await?
        .ok_or_else(|| PlatformError::DataSourceNotFound(id.to_string()))?;
    let health = health_for(state, id).await;
    Ok(DataSourceDto::from_record(record, health))
}
