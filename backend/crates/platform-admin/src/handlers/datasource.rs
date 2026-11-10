//! Data-source CRUD handlers (`/api/v1/datasources`), including the connection
//! test endpoint and live health enrichment.
//!
//! Storage owns the row; `platform-datasource`'s registry owns the live pools.
//! Writes keep the two in sync (best effort): a data source that fails to open a
//! pool is still persisted, and its health simply reports `unhealthy`.

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use chrono::Utc;
use platform_core::{DataSourceStatus, HealthReport, Permission, PlatformError, TenantContext};
use platform_datasource::{
    parse_credential_ref, CredentialCipher, CredentialRef, DataSourceRegistry, DataSourceSpec,
    PoolConfig,
};
use platform_storage::{DataSourceFilter, DataSourceRecord, DataSourceSort, NewAdminChange};
use serde_json::json;
use tracing::warn;
use uuid::Uuid;

use crate::dto::{
    normalize_paging, normalize_tags, parse_sort, parse_tag_filter, DataSourceDto,
    DataSourceListQuery, DataSourceTestRequest, DataSourceUpsertRequest, StatusPatchRequest,
};
use crate::handlers::admin_changes::record_change;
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
    state.authorize(&ctx, Permission::DatasourceRead)?;

    let sort = parse_sort(
        q.sort_by.as_deref(),
        q.order.as_deref(),
        DataSourceSort::WHITELIST,
    )?;
    let filter = DataSourceFilter {
        db_type: q.db_type,
        status: q.status,
        keyword: q.keyword,
        tags: parse_tag_filter(q.tags.as_deref())?,
        sort,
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
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    req.validate_credential_ref(state.allow_inline_credentials)?;
    req.validate_write_enabled()?;
    let tags = normalize_tags(&req.tags)?;

    // `save` is an upsert keyed on `id`: refuse to clobber a row owned by another
    // tenant (which would also silently move it between tenants). The previous
    // row, when present, becomes the `before` snapshot of §22.7.
    let existing = state.datasources.get(&req.id).await?;
    if let Some(existing) = &existing {
        if existing.tenant_id != ctx.tenant_id {
            return Err(PlatformError::Conflict("datasource id is already in use".into()).into());
        }
    }

    let credential = resolve_credential(&req, None, state.cipher.as_ref())?;
    let record = build_record(
        &ctx.tenant_id,
        req,
        credential,
        DataSourceStatus::Enabled,
        tags,
    );
    match existing.as_ref() {
        // Same tenant: keep the historical POST-as-upsert behaviour.
        Some(_) => state.datasources.save(&record).await?,
        // New id: INSERT .. ON CONFLICT DO NOTHING, so a concurrent create
        // cannot take over another tenant's row (§40.1).
        None => {
            if !state.datasources.insert_new(&record).await? {
                return Err(
                    PlatformError::Conflict("datasource id is already in use".into()).into(),
                );
            }
        }
    }
    register_record(&state, &record).await;
    record_upsert(&state, &ctx, existing.as_ref(), &record).await;

    Ok(Json(ApiResponse::ok(load_dto(&state, &record.id).await?)))
}

/// `GET /api/v1/datasources/:id` — detail with live health.
pub async fn get(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<DataSourceDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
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
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    req.validate_credential_ref(state.allow_inline_credentials)?;
    req.validate_write_enabled()?;
    let tags = normalize_tags(&req.tags)?;
    if req.id != id {
        return Err(ApiError::bad_request("path id does not match body id"));
    }

    let existing = tenant_record(&state, &ctx, &id).await?;
    let credential = resolve_credential(&req, Some(&existing), state.cipher.as_ref())?;
    let record = build_record(&ctx.tenant_id, req, credential, existing.status, tags);
    if !state.datasources.update(&record).await? {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    register_record(&state, &record).await;
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.update")
            .with_actor(ctx.user_id.clone())
            .with_target(&record.id)
            .with_before(change_snapshot(&existing))
            .with_after(change_snapshot(&record))
            .reversible(true),
    )
    .await;

    Ok(Json(ApiResponse::ok(load_dto(&state, &record.id).await?)))
}

/// `DELETE /api/v1/datasources/:id`.
pub async fn delete(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let record = tenant_record(&state, &ctx, &id).await?;
    // §16.1: remove the source's tool policies and `datasource`-kind grants in
    // the same transaction as the row, so a half-cleaned delete can never stand.
    if !state
        .datasources
        .delete_cascade(&ctx.tenant_id, &id)
        .await?
    {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    state.registry.remove(&id);
    // §22.7: the delete is irreversible (cascade + credentials), but the row is
    // still recorded so "who removed this source" survives.
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.delete")
            .with_actor(ctx.user_id.clone())
            .with_target(&record.id)
            .with_before(change_snapshot(&record)),
    )
    .await;
    Ok(Json(ApiResponse::ok(())))
}

/// `PATCH /api/v1/datasources/:id` — enable / disable. Disabling drops the pool.
pub async fn set_status(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Json(req): Json<StatusPatchRequest>,
) -> ApiResult<DataSourceDto> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    let record = tenant_record(&state, &ctx, &id).await?;
    if !state.datasources.set_status(&id, req.status).await? {
        return Err(PlatformError::DataSourceNotFound(id).into());
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.status")
            .with_actor(ctx.user_id.clone())
            .with_target(&id)
            .with_before(json!({ "status": record.status }))
            .with_after(json!({ "status": req.status }))
            .reversible(true),
    )
    .await;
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
    state.authorize(&ctx, Permission::DatasourceRead)?;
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

/// `POST /api/v1/datasources/test` — probe an **unsaved** data source with the
/// form's current plaintext (optimization-plan §1.3). Nothing is persisted.
pub async fn test_unsaved(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<DataSourceTestRequest>,
) -> ApiResult<HealthReport> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    let id = req.id.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
    let timeout = state.hot.current().mcp.query_timeout_secs;
    let spec = spec_from_test_request(&req, &id, &ctx.tenant_id, state.cipher.as_ref(), timeout)?;

    let probe = DataSourceRegistry::new();
    let report = match probe
        .register_from_spec(&spec, state.resolver.as_ref())
        .await
    {
        Ok(_) => probe
            .health_check(&id)
            .await
            .unwrap_or_else(|e| HealthReport::unhealthy(e.to_string())),
        Err(e) => HealthReport::unhealthy(e.to_string()),
    };
    Ok(Json(ApiResponse::ok(report)))
}

/// Build a spec from an unsaved test request. A password is encrypted (AAD = the
/// probe id) so the resolver can decrypt it while opening the throwaway pool.
fn spec_from_test_request(
    req: &DataSourceTestRequest,
    id: &str,
    tenant_id: &str,
    cipher: &CredentialCipher,
    statement_timeout_secs: u64,
) -> Result<DataSourceSpec, ApiError> {
    let credential_ref = if let Some(password) = req.password.as_deref().filter(|p| !p.is_empty()) {
        cipher.encrypt(id, password)?
    } else if let Some(value) = req.credential_ref.as_ref() {
        parse_credential_ref(value)?
    } else {
        return Err(ApiError::bad_request(
            "either `password` or `credential_ref` is required",
        ));
    };

    let pool: PoolConfig = req
        .pool_config
        .clone()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let mut spec = DataSourceSpec::new(id.to_string(), tenant_id, req.db_type, credential_ref);
    spec.host = req.host.clone();
    spec.port = req.port.map(|p| p as u16);
    spec.database = req.database.clone();
    spec.username = req.username.clone();
    spec.pool = pool;
    spec.readonly = req.readonly;
    spec.allowed_schemas = req.allowed_schemas.clone();
    spec.statement_timeout_secs = statement_timeout_secs;
    Ok(spec)
}

// --- helpers ---------------------------------------------------------------

/// Credential columns to persist: `(credential_ref, credential_enc, key_version)`.
type CredentialColumns = (serde_json::Value, Option<String>, Option<i32>);

/// Decide the credential columns for a create/update (`v2 §9.3`).
///
/// - A non-empty inbound `password` is encrypted (AES-256-GCM, AAD = data
///   source id) and stored as an `encrypted` reference **plus** the raw
///   ciphertext columns.
/// - Otherwise an explicit `credential_ref` (`env`/`vault`/`k8s`) replaces any
///   stored one and clears the ciphertext columns.
/// - On update, an absent/empty `password` with no new reference leaves the
///   stored credential untouched.
fn resolve_credential(
    req: &DataSourceUpsertRequest,
    existing: Option<&DataSourceRecord>,
    cipher: &CredentialCipher,
) -> Result<CredentialColumns, ApiError> {
    if let Some(password) = req.password() {
        let reference = cipher.encrypt(&req.id, password)?;
        if let CredentialRef::Encrypted {
            ciphertext,
            nonce,
            key_version,
        } = reference
        {
            let value = json!({
                "type": "encrypted",
                "ciphertext": ciphertext.clone(),
                "nonce": nonce,
                "key_version": key_version,
            });
            return Ok((value, Some(ciphertext), Some(key_version as i32)));
        }
        return Err(
            PlatformError::Internal("cipher returned a non-encrypted reference".into()).into(),
        );
    }

    if let Some(value) = req.credential_ref.clone() {
        return Ok((value, None, None));
    }

    if let Some(existing) = existing {
        return Ok((
            existing.credential_ref.clone(),
            existing.credential_enc.clone(),
            existing.key_version,
        ));
    }

    Err(ApiError::bad_request(
        "either `password` or `credential_ref` is required",
    ))
}

/// Build a persistable record from an upsert body and its resolved credential.
fn build_record(
    tenant_id: &str,
    req: DataSourceUpsertRequest,
    credential: CredentialColumns,
    status: DataSourceStatus,
    tags: Vec<String>,
) -> DataSourceRecord {
    let (credential_ref, credential_enc, key_version) = credential;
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
        credential_ref,
        credential_enc,
        key_version,
        pool_config: req.pool_config.unwrap_or_else(|| json!({})),
        readonly: req.readonly,
        write_enabled: req.write_enabled,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: req.allowed_schemas,
        status,
        created_at: now,
        updated_at: now,
        tags,
    }
}

/// Non-secret snapshot for the admin change log (§22.7).
///
/// Carries `credential_kind` only — never `credential_ref.var` / `.value`,
/// `credential_enc` or `key_version`: the change log is readable with
/// `audit:read` and must not become a second credential store.
fn change_snapshot(record: &DataSourceRecord) -> serde_json::Value {
    let credential_kind = record
        .credential_ref
        .get("type")
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    json!({
        "name": record.name,
        "db_type": record.db_type,
        "host": record.host,
        "port": record.port,
        "database": record.database,
        "username": record.username,
        "pool_config": record.pool_config,
        "readonly": record.readonly,
        "write_enabled": record.write_enabled,
        "allowed_schemas": record.allowed_schemas,
        "tags": record.tags,
        "status": record.status,
        "credential_kind": credential_kind,
    })
}

/// Record a create/update (§22.7). `create` is an upsert, so overwriting an
/// existing row of the same tenant is recorded as `datasource.update` with a
/// `before` snapshot — one write, one record.
async fn record_upsert(
    state: &AdminState,
    ctx: &TenantContext,
    existing: Option<&DataSourceRecord>,
    record: &DataSourceRecord,
) {
    let action = if existing.is_some() {
        "datasource.update"
    } else {
        "datasource.create"
    };
    let mut change = NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), action)
        .with_actor(ctx.user_id.clone())
        .with_target(&record.id)
        .with_after(change_snapshot(record));
    if let Some(previous) = existing {
        change = change
            .with_before(change_snapshot(previous))
            .reversible(true);
    }
    record_change(state, change).await;
}

/// Open (or reopen) the pool for `record`, logging rather than failing a write.
pub(crate) async fn register_record(state: &AdminState, record: &DataSourceRecord) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::DatabaseType;
    use platform_datasource::MasterKey;

    /// base64 of 32 bytes of 0x07 — a valid AES-256 key for tests only.
    const TEST_KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

    fn cipher() -> CredentialCipher {
        CredentialCipher::new(MasterKey::from_base64(TEST_KEY).unwrap())
    }

    fn request(password: Option<&str>) -> DataSourceUpsertRequest {
        DataSourceUpsertRequest {
            id: "ds-a".into(),
            name: "Analytics".into(),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("analytics".into()),
            username: Some("reader".into()),
            credential_ref: None,
            password: password.map(str::to_string),
            pool_config: None,
            readonly: true,
            write_enabled: false,
            allowed_schemas: vec![],
            tags: Vec::new(),
        }
    }

    fn existing_record() -> DataSourceRecord {
        DataSourceRecord {
            id: "ds-a".into(),
            tenant_id: "t1".into(),
            name: "Analytics".into(),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("analytics".into()),
            username: Some("reader".into()),
            credential_ref: serde_json::json!({"type": "env", "var": "PG_PW"}),
            credential_enc: Some("existing-ciphertext".into()),
            key_version: Some(1),
            pool_config: serde_json::json!({}),
            readonly: true,
            write_enabled: false,
            ssh_tunnel: None,
            ssh_secret_enc: None,
            ssh_key_version: None,
            allowed_schemas: vec![],
            status: DataSourceStatus::Enabled,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            tags: Vec::new(),
        }
    }

    #[test]
    fn password_is_encrypted_into_both_columns() {
        let req = request(Some("s3cret"));
        let (reference, enc, version) = resolve_credential(&req, None, &cipher()).unwrap();

        assert_eq!(reference["type"], "encrypted");
        assert_eq!(reference["key_version"], 1);
        assert_eq!(
            enc.as_deref(),
            reference["ciphertext"].as_str(),
            "credential_enc must mirror the ref ciphertext"
        );
        assert_eq!(version, Some(1));

        // Decrypts under the owning data source id; AAD binding rejects others.
        let parsed = platform_datasource::parse_credential_ref(&reference).unwrap();
        assert!(cipher().decrypt("ds-a", &parsed).is_ok());
        assert!(
            cipher().decrypt("ds-b", &parsed).is_err(),
            "ciphertext must not be replayable on another data source"
        );
    }

    #[test]
    fn empty_password_keeps_existing_credential() {
        let existing = existing_record();
        let req = request(Some(""));
        let (reference, enc, version) =
            resolve_credential(&req, Some(&existing), &cipher()).unwrap();

        assert_eq!(reference, existing.credential_ref);
        assert_eq!(enc, existing.credential_enc);
        assert_eq!(version, existing.key_version);
    }

    #[test]
    fn create_without_password_or_ref_is_400() {
        let req = request(None);
        let err = resolve_credential(&req, None, &cipher()).unwrap_err();
        assert_eq!(err.status, 400);
    }

    fn test_request(password: Option<&str>) -> DataSourceTestRequest {
        DataSourceTestRequest {
            id: Some("ds-a".into()),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("analytics".into()),
            username: Some("reader".into()),
            credential_ref: None,
            password: password.map(str::to_string),
            pool_config: None,
            readonly: true,
            allowed_schemas: vec![],
        }
    }

    #[test]
    fn unsaved_test_encrypts_password_for_probe() {
        let req = test_request(Some("s3cret"));
        let spec = spec_from_test_request(&req, "ds-a", "t1", &cipher(), 15).unwrap();
        assert!(matches!(
            spec.credential_ref,
            platform_datasource::CredentialRef::Encrypted { key_version: 1, .. }
        ));
        assert_eq!(spec.port, Some(5432));
        assert_eq!(spec.host.as_deref(), Some("pg.internal"));
    }

    #[test]
    fn unsaved_test_without_credentials_is_400() {
        let req = test_request(None);
        let err = spec_from_test_request(&req, "ds-a", "t1", &cipher(), 15).unwrap_err();
        assert_eq!(err.status, 400);
    }
}
