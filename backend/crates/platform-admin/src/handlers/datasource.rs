//! Data-source CRUD handlers (`/api/v1/datasources`), including the connection
//! test endpoint and health-snapshot enrichment.
//!
//! Storage owns the row; `platform-datasource`'s registry owns the live pools.
//! Writes keep the two in sync (best effort): a data source that fails to open a
//! pool is still persisted, and its health simply reports `unhealthy`.
//!
//! §48.1: list/detail responses read the registry's background health snapshot
//! instead of probing inline, so an unreachable source can never stall a list
//! request (and block deletion from the UI). `/test` is still a live probe and
//! writes its result back to the snapshot.

use axum::extract::{Extension, Path, Query, State};
use axum::Json;
use chrono::Utc;
use dashmap::DashMap;
use platform_core::{
    DataSourceStatus, DatabaseType, HealthReport, Permission, PlatformError, TenantContext,
};
use platform_datasource::tunnel::{
    DEFAULT_CONNECT_TIMEOUT_SECS, DEFAULT_KEEPALIVE_SECS, DEFAULT_SSH_PORT,
};
use platform_datasource::{
    normalize_private_key, parse_credential_ref, CredentialCipher, CredentialRef,
    DataSourceRegistry, DataSourceSpec, PoolConfig, RegistryOptions, SshAuth, SshAuthKind,
    SshTunnelConfig, SshTunnelJson, SSH_SECRET_SCOPE,
};
use platform_storage::{DataSourceFilter, DataSourceRecord, DataSourceSort, NewAdminChange};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tracing::warn;
use uuid::Uuid;

use crate::dto::{
    normalize_paging, normalize_tags, parse_sort, parse_tag_filter, DataSourceDto,
    DataSourceListQuery, DataSourceSchemaDto, DataSourceSchemaQuery, DataSourceTablesDto,
    DataSourceTestRequest, DataSourceUpsertRequest, SchemaColumnDto, SchemaTableDto,
    SchemaTableNameDto, SshTunnelUpsert, StatusPatchRequest,
};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult, PageResult};
use crate::spec::spec_from_record;
use crate::state::AdminState;

/// §52: editor completion metadata cache (per query shape).
const SCHEMA_CACHE_TTL: Duration = Duration::from_secs(300);
const SCHEMA_LIMIT_DEFAULT: u32 = 100;
const SCHEMA_LIMIT_MAX: u32 = 200;
const SCHEMA_CACHE_MAX: usize = 512;
const SCHEMA_TABLES_MAX: usize = 100;

struct CachedSchemaPage {
    at: Instant,
    value: DataSourceSchemaDto,
}

static SCHEMA_CACHE: LazyLock<DashMap<String, CachedSchemaPage>> = LazyLock::new(DashMap::new);

/// §53: table-name catalog (no columns) for editor completion.
const TABLES_CACHE_TTL: Duration = Duration::from_secs(300);
const TABLES_CACHE_MAX: usize = 512;
const TABLES_LIMIT_MAX: usize = 2000;
const TABLES_SCHEMA_MAX: usize = 100;

struct CachedTableCatalog {
    at: Instant,
    value: DataSourceTablesDto,
}

static TABLES_CACHE: LazyLock<DashMap<String, CachedTableCatalog>> = LazyLock::new(DashMap::new);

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
        let health = health_for(&state, &record.id);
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
    req.validate_database()?;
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
    let ssh = resolve_ssh(&req, existing.as_ref(), state.cipher.as_ref())?;
    let record = build_record(
        &ctx.tenant_id,
        req,
        credential,
        ssh,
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
    req.validate_database()?;
    let tags = normalize_tags(&req.tags)?;
    if req.id != id {
        return Err(ApiError::bad_request("path id does not match body id"));
    }

    let existing = tenant_record(&state, &ctx, &id).await?;
    let credential = resolve_credential(&req, Some(&existing), state.cipher.as_ref())?;
    let ssh = resolve_ssh(&req, Some(&existing), state.cipher.as_ref())?;
    let record = build_record(&ctx.tenant_id, req, credential, ssh, existing.status, tags);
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

/// `GET /api/v1/datasources/:id/schema` — table/column metadata for the SQL
/// editor's completion (§52). Read-only; cached for 5 minutes per query shape.
pub async fn schema(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    Query(q): Query<DataSourceSchemaQuery>,
) -> ApiResult<DataSourceSchemaDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    tenant_record(&state, &ctx, &id).await?;
    state.authorize_datasource(&ctx, &id)?;

    let handle = state
        .registry
        .get_for_tenant(&ctx.tenant_id, &id)
        .ok_or_else(|| PlatformError::Internal("data source pool is not ready".into()))?;
    let limit = q
        .limit
        .unwrap_or(SCHEMA_LIMIT_DEFAULT)
        .clamp(1, SCHEMA_LIMIT_MAX) as usize;
    let schema = q
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let cursor = q
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let mut tables: Vec<String> = q
        .tables
        .as_deref()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .take(SCHEMA_TABLES_MAX)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    tables.sort();
    tables.dedup();
    let key = format!(
        "{}\u{1f}{}\u{1f}{schema:?}\u{1f}{cursor:?}\u{1f}{limit}\u{1f}{}",
        ctx.tenant_id,
        id,
        tables.join(",")
    );
    if let Some(hit) = SCHEMA_CACHE.get(&key) {
        if hit.at.elapsed() < SCHEMA_CACHE_TTL {
            return Ok(Json(ApiResponse::ok(hit.value.clone())));
        }
    }

    let page = handle
        .adapter()
        .inspect_metadata(schema.as_deref(), &tables, cursor.as_deref(), limit)
        .await?;
    let next_cursor = if page.truncated {
        page.tables.last().map(|table| table.table.clone())
    } else {
        None
    };
    let dto = DataSourceSchemaDto {
        schema: page.schema,
        tables: page
            .tables
            .into_iter()
            .map(|table| SchemaTableDto {
                name: table.table,
                columns: table
                    .columns
                    .into_iter()
                    .map(|column| SchemaColumnDto {
                        name: column.name,
                        data_type: column.data_type,
                    })
                    .collect(),
            })
            .collect(),
        truncated: page.truncated,
        next_cursor,
    };

    if SCHEMA_CACHE.len() >= SCHEMA_CACHE_MAX {
        SCHEMA_CACHE.retain(|_, entry| entry.at.elapsed() < SCHEMA_CACHE_TTL);
    }
    SCHEMA_CACHE.insert(
        key,
        CachedSchemaPage {
            at: Instant::now(),
            value: dto.clone(),
        },
    );
    Ok(Json(ApiResponse::ok(dto)))
}

/// `GET /api/v1/datasources/:id/tables` — all schema/table names without
/// columns, for the SQL editor's table-name completion (§53). Cached 5 minutes.
pub async fn table_catalog(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<DataSourceTablesDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    tenant_record(&state, &ctx, &id).await?;
    state.authorize_datasource(&ctx, &id)?;

    let handle = state
        .registry
        .get_for_tenant(&ctx.tenant_id, &id)
        .ok_or_else(|| PlatformError::Internal("data source pool is not ready".into()))?;
    let key = format!("{}\u{1f}{id}", ctx.tenant_id);
    if let Some(hit) = TABLES_CACHE.get(&key) {
        if hit.at.elapsed() < TABLES_CACHE_TTL {
            return Ok(Json(ApiResponse::ok(hit.value.clone())));
        }
    }

    let mut schemas = handle.adapter().list_schemas().await?;
    schemas.sort();
    schemas.dedup();
    let mut truncated = schemas.len() > TABLES_SCHEMA_MAX;
    schemas.truncate(TABLES_SCHEMA_MAX);

    let mut tables = Vec::new();
    'outer: for schema_name in &schemas {
        match handle.adapter().list_tables(Some(schema_name)).await {
            Ok(found) => {
                for table in found {
                    if tables.len() >= TABLES_LIMIT_MAX {
                        truncated = true;
                        break 'outer;
                    }
                    tables.push(SchemaTableNameDto {
                        schema: table.schema.unwrap_or_else(|| schema_name.clone()),
                        name: table.name,
                    });
                }
            }
            Err(error) => {
                warn!(datasource = %id, schema = %schema_name, error = %error, "table catalog skipped a schema");
            }
        }
    }
    tables.sort_by(|a, b| a.schema.cmp(&b.schema).then(a.name.cmp(&b.name)));

    let dto = DataSourceTablesDto {
        schemas,
        tables,
        truncated,
    };
    if TABLES_CACHE.len() >= TABLES_CACHE_MAX {
        TABLES_CACHE.retain(|_, entry| entry.at.elapsed() < TABLES_CACHE_TTL);
    }
    TABLES_CACHE.insert(
        key,
        CachedTableCatalog {
            at: Instant::now(),
            value: dto.clone(),
        },
    );
    Ok(Json(ApiResponse::ok(dto)))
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
    // §48.1: a manual test is the freshest signal available — publish it so the
    // next list/detail response reflects it without another probe.
    state.registry.record_health(&id, report.clone());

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
    req.validate_database()?;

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
    // §46.1: a probe honours the tunnel too, so the UI can test before saving.
    if let Some(tunnel) = req.ssh_tunnel.as_ref() {
        let (json, reference) = ssh_tunnel_parts(
            tunnel,
            req.db_type,
            id,
            req.ssh_password.as_deref(),
            req.ssh_private_key.as_deref(),
            req.ssh_private_key_passphrase.as_deref(),
            cipher,
        )?;
        let reference = reference
            .ok_or_else(|| ApiError::bad_request("an SSH secret is required to test a tunnel"))?;
        spec.ssh_tunnel = Some(platform_datasource::SshTunnelSpec {
            host: json.host,
            port: json.port,
            user: json.user,
            auth: json.auth,
            secret: reference,
            host_key_sha256: json.host_key_sha256,
            connect_timeout_secs: json.connect_timeout_secs,
            keepalive_secs: json.keepalive_secs,
        });
    }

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
/// Columns for the three SSH fields (§46.3):
/// `(ssh_tunnel, ssh_secret_enc, ssh_key_version)`.
type SshColumns = (Option<serde_json::Value>, Option<String>, Option<i32>);

/// Resolve the tunnel block for create/update (§46.1 / §46.2).
///
/// - No `ssh_tunnel` in the body ⇒ all three columns are cleared (direct link).
/// - A new secret (`ssh_password` / `ssh_private_key`) is encrypted with the
///   `ssh-secret` AAD scope.
/// - Without a new secret, the stored one is reused — but only when the auth
///   kind is unchanged, otherwise the caller gets a 400 instead of a silently
///   broken source.
fn resolve_ssh(
    req: &DataSourceUpsertRequest,
    existing: Option<&DataSourceRecord>,
    cipher: &CredentialCipher,
) -> Result<SshColumns, ApiError> {
    let Some(tunnel) = req.ssh_tunnel.as_ref() else {
        return Ok((None, None, None));
    };
    let (json, reference) = ssh_tunnel_parts(
        tunnel,
        req.db_type,
        &req.id,
        req.ssh_password.as_deref(),
        req.ssh_private_key.as_deref(),
        req.ssh_private_key_passphrase.as_deref(),
        cipher,
    )?;

    if let Some(reference) = reference {
        let stored = serde_json::to_string(&reference)
            .map_err(|e| ApiError::from(PlatformError::Internal(e.to_string())))?;
        let value = serde_json::to_value(&json)
            .map_err(|e| ApiError::from(PlatformError::Internal(e.to_string())))?;
        return Ok((Some(value), Some(stored), Some(cipher.key_version() as i32)));
    }

    // No new secret: reuse the stored one, but only for the same auth kind.
    match existing {
        Some(record) if record.ssh_secret_enc.is_some() => {
            let previous_auth = record
                .ssh_tunnel
                .as_ref()
                .and_then(|v| v.get("auth"))
                .and_then(|v| v.as_str());
            if previous_auth != Some(json.auth.as_str()) {
                return Err(ApiError::bad_request(
                    "changing ssh_tunnel.auth requires a new SSH secret",
                ));
            }
            let value = serde_json::to_value(&json)
                .map_err(|e| ApiError::from(PlatformError::Internal(e.to_string())))?;
            Ok((
                Some(value),
                record.ssh_secret_enc.clone(),
                record.ssh_key_version,
            ))
        }
        _ => Err(ApiError::bad_request(match json.auth {
            SshAuthKind::Password => "ssh_password is required for a new tunnel",
            SshAuthKind::PrivateKey => "ssh_private_key is required for a new tunnel",
        })),
    }
}

/// Shared tunnel parsing: validate §46.2 and encrypt a new secret, if given.
/// Returns the stored JSON plus the encrypted reference (None = reuse stored).
#[allow(clippy::too_many_arguments)]
fn ssh_tunnel_parts(
    tunnel: &SshTunnelUpsert,
    db_type: DatabaseType,
    id: &str,
    password: Option<&str>,
    private_key: Option<&str>,
    passphrase: Option<&str>,
    cipher: &CredentialCipher,
) -> Result<(SshTunnelJson, Option<CredentialRef>), ApiError> {
    if db_type == DatabaseType::Sqlite {
        return Err(ApiError::bad_request(
            "ssh_tunnel is not supported for sqlite data sources",
        ));
    }
    let auth = match tunnel.auth.trim() {
        "password" => SshAuthKind::Password,
        "private_key" => SshAuthKind::PrivateKey,
        other => {
            return Err(ApiError::bad_request(format!(
                "ssh_tunnel.auth must be password or private_key, got {other}"
            )))
        }
    };
    let json = SshTunnelJson {
        host: tunnel.host.clone(),
        port: tunnel.port.unwrap_or(DEFAULT_SSH_PORT),
        user: tunnel.user.clone(),
        auth,
        host_key_sha256: tunnel.host_key_sha256.clone(),
        connect_timeout_secs: tunnel
            .connect_timeout_secs
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT_SECS),
        keepalive_secs: tunnel.keepalive_secs.unwrap_or(DEFAULT_KEEPALIVE_SECS),
    };

    let options = RegistryOptions::from_env();
    // §46.6: writing a tunnel while the server switch is off is a 400, not a
    // stored-but-unusable row.
    if !options.allow_ssh_tunnel {
        return Err(ApiError::bad_request(
            "ssh tunnel is disabled on this server (PLATFORM_SSH_TUNNEL_ENABLED)",
        ));
    }
    let shape = SshTunnelConfig {
        host: json.host.clone(),
        port: json.port,
        user: json.user.clone(),
        auth: SshAuth::Password(SecretString::from("placeholder".to_string())),
        host_key_sha256: json.host_key_sha256.clone(),
        connect_timeout_secs: json.connect_timeout_secs,
        keepalive_secs: json.keepalive_secs,
        allow_insecure_host_key: options.allow_insecure_ssh_host_key,
    };
    shape
        .validate_shape()
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    let plaintext: Option<String> = match auth {
        SshAuthKind::Password => password.filter(|p| !p.is_empty()).map(str::to_string),
        SshAuthKind::PrivateKey => match private_key.filter(|k| !k.is_empty()) {
            Some(key) => {
                let normalized = normalize_private_key(key, passphrase)
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
                Some(normalized.expose_secret().to_string())
            }
            None => None,
        },
    };

    match plaintext {
        Some(secret) => {
            if auth == SshAuthKind::Password && secret.is_empty() {
                return Err(ApiError::bad_request("ssh_password must not be empty"));
            }
            let reference = cipher
                .encrypt_scoped(SSH_SECRET_SCOPE, id, &secret)
                .map_err(ApiError::from)?;
            Ok((json, Some(reference)))
        }
        None => Ok((json, None)),
    }
}

fn build_record(
    tenant_id: &str,
    req: DataSourceUpsertRequest,
    credential: CredentialColumns,
    ssh: SshColumns,
    status: DataSourceStatus,
    tags: Vec<String>,
) -> DataSourceRecord {
    let (credential_ref, credential_enc, key_version) = credential;
    let (ssh_tunnel, ssh_secret_enc, ssh_key_version) = ssh;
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
        ssh_tunnel,
        ssh_secret_enc,
        ssh_key_version,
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
        // §46: non-secret tunnel view only — never the ciphertext or key version.
        "ssh_tunnel": record.ssh_tunnel,
        "has_ssh_secret": record.ssh_secret_enc.is_some(),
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

/// §48.1: the registry's last background snapshot for a registered source.
/// Pure in-memory — `None` means "not probed yet", never "unhealthy".
fn health_for(state: &AdminState, id: &str) -> Option<HealthReport> {
    state.registry.cached_health(id)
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
    let health = health_for(state, id);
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
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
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
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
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
