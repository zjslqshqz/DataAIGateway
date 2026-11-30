//! Request / response shapes for the admin REST API (BE-10).
//!
//! Response payloads reuse the `platform-storage` row types where they already
//! serialise cleanly (`AuditLog`, `ExternalTarget`, `Tenant`, `User`); DTOs are
//! defined here only where the wire shape needs enrichment or a request body.

use chrono::{DateTime, NaiveDate, Utc};
use platform_core::{
    DataSourceStatus, DatabaseType, Grant, GrantKind, HealthReport, Permission, PlatformError,
    Role, ToolPolicy,
};
use platform_mcp_server::{PromptSpec, ResourceSpec, BASE_TOOLS};
use platform_storage::{
    ApiKey, ColumnMask, DataSourceRecord, MaskStrategy, SortDirection, SortSpec, SupportSession,
    TenantOverview, UsageSummary, User,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::str::FromStr;

use crate::response::{ApiError, PageResult};

/// Default page size and hard cap for list endpoints (`docs/interfaces.md` §2).
pub const DEFAULT_PAGE_SIZE: u32 = 20;
pub const MAX_PAGE_SIZE: u32 = 100;

fn default_page() -> u32 {
    1
}

fn default_page_size() -> u32 {
    DEFAULT_PAGE_SIZE
}

fn default_true() -> bool {
    true
}

/// Clamp `(page, page_size)` into valid bounds and derive the SQL offset.
pub fn normalize_paging(page: Option<u32>, page_size: Option<u32>) -> (u32, u32, i64) {
    let page = page.unwrap_or_else(default_page).max(1);
    let page_size = page_size
        .unwrap_or_else(default_page_size)
        .clamp(1, MAX_PAGE_SIZE);
    let offset = i64::from(page - 1) * i64::from(page_size);
    (page, page_size, offset)
}

/// Parse optional `sort_by` / `order` into a typed sort (`docs/interfaces.md`
/// §2.1).
///
/// `whitelist` is the repository's own field enum list, so the accepted names
/// and the SQL columns cannot drift apart. An unknown `sort_by` or `order` is a
/// 400. Omitting `sort_by` returns `None` (the endpoint's default order) and
/// ignores `order`, so old clients keep their exact behaviour.
pub fn parse_sort<F: Copy>(
    sort_by: Option<&str>,
    order: Option<&str>,
    whitelist: &[(&str, F)],
) -> Result<Option<SortSpec<F>>, ApiError> {
    let Some(raw) = sort_by.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let direction = parse_sort_direction(order)?;
    let field = whitelist
        .iter()
        .find(|(name, _)| *name == raw)
        .map(|(_, field)| *field)
        .ok_or_else(|| ApiError::bad_request(format!("unsupported sort_by: `{raw}`")))?;
    Ok(Some(SortSpec::new(field, direction)))
}

/// `asc` / `desc` (default `desc`); anything else is a 400.
fn parse_sort_direction(order: Option<&str>) -> Result<SortDirection, ApiError> {
    match order.map(str::trim) {
        None | Some("") | Some("desc") => Ok(SortDirection::Desc),
        Some("asc") => Ok(SortDirection::Asc),
        Some(other) => Err(ApiError::bad_request(format!(
            "unsupported order: `{other}` (expected `asc` or `desc`)"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    /// Tenant to resolve the username in (`docs/interfaces.md` §4.1).
    /// Omitted / null / blank = the platform default tenant, so pre-BE1
    /// clients (which send only username + password) keep working.
    #[serde(default)]
    pub tenant: Option<String>,
}

/// Login result (§4 / §4.1 / §51).
///
/// A user without TOTP gets the original session fields plus
/// `totp_required: false`; a TOTP user gets only the challenge pair and must
/// call `/auth/login/totp`. `skip_serializing_if` keeps each shape clean.
#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub totp_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    /// Unix seconds (`docs/interfaces.md` §4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub challenge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub challenge_expires_at: Option<i64>,
}

impl LoginResponse {
    pub fn session(token: String, role: String, tenant_id: String, expires_at: i64) -> Self {
        Self {
            totp_required: false,
            token: Some(token),
            role: Some(role),
            tenant_id: Some(tenant_id),
            expires_at: Some(expires_at),
            challenge: None,
            challenge_expires_at: None,
        }
    }

    pub fn totp_required(challenge: String, challenge_expires_at: i64) -> Self {
        Self {
            totp_required: true,
            token: None,
            role: None,
            tenant_id: None,
            expires_at: None,
            challenge: Some(challenge),
            challenge_expires_at: Some(challenge_expires_at),
        }
    }
}

/// `POST /api/v1/auth/login/totp` body (§51).
#[derive(Debug, Deserialize)]
pub struct LoginTotpRequest {
    pub challenge: String,
    pub code: String,
}

/// `GET /api/v1/auth/totp/status` (§51).
#[derive(Debug, Serialize)]
pub struct TotpStatusResponse {
    pub enabled: bool,
    pub pending: bool,
}

/// `POST /api/v1/auth/totp/setup` body — re-authentication (§51).
#[derive(Debug, Deserialize)]
pub struct TotpSetupRequest {
    pub password: String,
}

/// `POST /api/v1/auth/totp/setup` response.
#[derive(Debug, Serialize)]
pub struct TotpSetupResponse {
    pub secret: String,
    pub otpauth_url: String,
    pub expires_at: i64,
}

/// `POST /api/v1/auth/totp/activate` body.
#[derive(Debug, Deserialize)]
pub struct TotpActivateRequest {
    pub code: String,
}

/// `POST /api/v1/auth/totp/disable` body — password **and** a current code.
#[derive(Debug, Deserialize)]
pub struct TotpDisableRequest {
    pub password: String,
    pub code: String,
}

/// `GET /api/v1/auth/userinfo` payload (`docs/interfaces.md` §5.2), rebuilt from
/// the caller's [`platform_core::TenantContext`].
#[derive(Debug, Serialize)]
pub struct UserInfoResponse {
    pub username: String,
    pub role: String,
    pub tenant_id: String,
    pub datasource_ids: Vec<String>,
    /// Process-wide IANA timezone (§39.3); the console formats every timestamp
    /// with it so the UI never mixes zones.
    pub timezone: String,
}

// ---------------------------------------------------------------------------
// Users (interfaces v2 §5.3)
// ---------------------------------------------------------------------------

/// `GET /api/v1/users?page=&page_size=&sort_by=&order=`.
#[derive(Debug, Deserialize)]
pub struct UserListQuery {
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
    /// Whitelisted column (§2.1); see [`platform_storage::UserSort`].
    #[serde(default)]
    pub sort_by: Option<String>,
    /// `asc` / `desc` (default `desc`).
    #[serde(default)]
    pub order: Option<String>,
}

/// `POST /api/v1/users` body. `password` is inbound-only (hashed before storage).
#[derive(Debug, Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    pub role: String,
}

/// `PATCH /api/v1/users/{id}/role` body.
#[derive(Debug, Deserialize)]
pub struct UpdateUserRoleRequest {
    pub role: String,
}

/// List-item / create-response shape (§5.3): never carries `password_hash` or
/// `tenant_id`.
#[derive(Debug, Serialize)]
pub struct UserDto {
    pub id: String,
    pub username: String,
    pub role: String,
    /// §5.3 / §51: whether TOTP is enabled; the secret is never exposed.
    pub totp_enabled: bool,
    pub created_at: DateTime<Utc>,
}

impl UserDto {
    pub fn from_user(user: User) -> Self {
        Self {
            id: user.id,
            username: user.username,
            role: user.role.as_str().to_string(),
            totp_enabled: user.totp_enabled,
            created_at: user.created_at,
        }
    }
}

// ---------------------------------------------------------------------------
// Tenants (interfaces v2 §5.4)
// ---------------------------------------------------------------------------

/// `GET /api/v1/tenants?page=&page_size=&sort_by=&order=`.
#[derive(Debug, Deserialize)]
pub struct TenantListQuery {
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
    /// Whitelisted column (§2.1); see [`platform_storage::TenantSort`].
    #[serde(default)]
    pub sort_by: Option<String>,
    /// `asc` / `desc` (default `desc`).
    #[serde(default)]
    pub order: Option<String>,
}

/// `POST /api/v1/tenants` body. `id` is optional; a UUID is generated when
/// omitted.
#[derive(Debug, Deserialize)]
pub struct CreateTenantRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
}

/// `PATCH /api/v1/tenants/{id}` body.
#[derive(Debug, Deserialize)]
pub struct UpdateTenantRequest {
    pub name: String,
}

/// `DELETE /api/v1/tenants/{id}?cascade=&confirm=` query (BE4,
/// `docs/interfaces.md` §5.4.1, frozen 2026-10-27).
///
/// Both fields are optional: omitting `cascade` keeps the original
/// "empty tenant only" behaviour. `confirm` must repeat the tenant id exactly
/// when `cascade=true` — it is the second confirmation for a destructive,
/// irreversible operation.
#[derive(Debug, Default, Deserialize)]
pub struct DeleteTenantQuery {
    #[serde(default)]
    pub cascade: Option<bool>,
    #[serde(default)]
    pub confirm: Option<String>,
}

/// Tenant ids appear in URLs and are stored verbatim, so keep them to a
/// conservative set that never needs escaping (`docs/interfaces.md` §5.4).
pub fn is_valid_tenant_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parse a `role` string against the `admin|operator|viewer` word list (§5.3),
/// reporting an unknown value as `400`.
pub fn parse_role(raw: &str) -> Result<Role, ApiError> {
    Role::from_str(raw.trim()).map_err(|_| ApiError::bad_request(format!("unknown role: `{raw}`")))
}

// ---------------------------------------------------------------------------
// API keys (interfaces §18.2)
// ---------------------------------------------------------------------------

/// `POST /api/v1/api-keys` body. `role` defaults to `viewer`; an empty
/// `datasource_ids` means "every data source in the tenant" (§18.1).
#[derive(Debug, Deserialize)]
pub struct CreateApiKeyRequest {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub datasource_ids: Option<Vec<String>>,
    /// Hard expiry (§38); `None` = never expires.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `PATCH /api/v1/api-keys/{id}` body (§38.2).
///
/// Absent field = leave unchanged; `expires_at: null` = never expires. The
/// double option is what distinguishes those two cases.
#[derive(Debug, Deserialize)]
pub struct UpdateApiKeyRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub datasource_ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub expires_at: Option<Option<DateTime<Utc>>>,
}

/// `Some(inner)` when the field is present (including explicit `null`), so a
/// patch can tell "absent" from "set to null".
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// One key as the API exposes it — never the hash, never the plaintext.
#[derive(Debug, Serialize)]
pub struct ApiKeyDto {
    pub id: String,
    pub name: String,
    pub role: String,
    pub datasource_ids: Vec<String>,
    pub enabled: bool,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl ApiKeyDto {
    pub fn from_key(key: ApiKey) -> Self {
        Self {
            id: key.id,
            name: key.name,
            role: key.role.as_str().to_string(),
            datasource_ids: key.datasource_ids,
            enabled: key.enabled,
            revoked_at: key.revoked_at,
            last_used_at: key.last_used_at,
            expires_at: key.expires_at,
            created_at: key.created_at,
        }
    }
}

/// `201` body of `POST /api/v1/api-keys`: the plaintext appears **once** here.
#[derive(Debug, Serialize)]
pub struct CreatedApiKey {
    pub key: ApiKeyDto,
    pub raw_key: String,
}

// ---------------------------------------------------------------------------
// Data sources
// ---------------------------------------------------------------------------

/// List filter: `GET /api/v1/datasources?type=&status=&keyword=`.
#[derive(Debug, Deserialize)]
pub struct DataSourceListQuery {
    #[serde(rename = "type", default)]
    pub db_type: Option<DatabaseType>,
    #[serde(default)]
    pub status: Option<DataSourceStatus>,
    #[serde(default)]
    pub keyword: Option<String>,
    /// Comma-separated tags; all must match (AND, §36.2).
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
    /// Whitelisted column (§2.1); see [`platform_storage::DataSourceSort`].
    #[serde(default)]
    pub sort_by: Option<String>,
    /// `asc` / `desc` (default `desc`).
    #[serde(default)]
    pub order: Option<String>,
}

/// Create / update body.
///
/// Credentials arrive either as a plaintext `password` (encrypted server-side,
/// v2 §9.3) or as an opaque `credential_ref` (`env` / `vault` / `k8s`). A
/// plaintext `inline` reference is rejected here. `pool_config` stays opaque.
#[derive(Debug, Deserialize)]
pub struct DataSourceUpsertRequest {
    pub id: String,
    pub name: String,
    pub db_type: DatabaseType,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<i32>,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    /// Opaque credential reference. Ignored when `password` is supplied.
    #[serde(default)]
    pub credential_ref: Option<Value>,
    /// Plaintext password — **inbound only, never persisted or echoed**. Empty
    /// or absent leaves any existing password unchanged (§9.3).
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub pool_config: Option<Value>,
    #[serde(default = "default_true")]
    pub readonly: bool,
    /// Opt in to the privileged write tool (interfaces.md §20.2). Requires
    /// `readonly = false`.
    #[serde(default)]
    pub write_enabled: bool,
    #[serde(default)]
    pub allowed_schemas: Vec<String>,
    /// Free-text tags (§36); normalised to lowercase, deduplicated.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Jump-host tunnel (§46). Absent or `null` clears it (direct connection).
    #[serde(default)]
    pub ssh_tunnel: Option<SshTunnelUpsert>,
    /// SSH password — **inbound only**. Absent/empty keeps the stored secret.
    #[serde(default)]
    pub ssh_password: Option<String>,
    /// SSH private key (OpenSSH/PEM) — **inbound only**.
    #[serde(default)]
    pub ssh_private_key: Option<String>,
    /// Passphrase for an encrypted private key — **inbound only**; consumed at
    /// validation time and never stored (§46.1).
    #[serde(default)]
    pub ssh_private_key_passphrase: Option<String>,
}

/// Inbound jump-host shape (§46.1). Field requirements live in
/// `platform-datasource` (§46.2); this struct only carries them.
#[derive(Debug, Clone, Deserialize)]
pub struct SshTunnelUpsert {
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    pub user: String,
    pub auth: String,
    #[serde(default)]
    pub host_key_sha256: Option<String>,
    #[serde(default)]
    pub connect_timeout_secs: Option<u64>,
    #[serde(default)]
    pub keepalive_secs: Option<u64>,
}

impl DataSourceUpsertRequest {
    /// §20.2: a writable source must also stop being a read-only one.
    pub fn validate_write_enabled(&self) -> Result<(), PlatformError> {
        if self.write_enabled && self.readonly {
            return Err(PlatformError::BadRequest(
                "write_enabled requires readonly = false".into(),
            ));
        }
        Ok(())
    }

    /// §47.3: MySQL has no server-side default database.
    pub fn validate_database(&self) -> Result<(), ApiError> {
        validate_datasource_database(self.db_type, self.database.as_deref())
    }

    /// The inbound password to encrypt, or `None` when absent/empty (no-op).
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }

    /// Validate an opaque credential reference, if one was supplied. A
    /// malformed body is a client error, so it maps to HTTP 400.
    pub fn validate_credential_ref(&self, allow_inline: bool) -> Result<(), ApiError> {
        validate_credential_ref_value(self.credential_ref.as_ref(), allow_inline)
    }
}

/// The one credential-reference validator (interfaces §9.2 / §18.3).
///
/// Data sources and external MCP targets share it so the two surfaces can never
/// drift: `env` / `vault` / `k8s` are opaque references, `inline` is gated by the
/// single `PLATFORM_ALLOW_INLINE_CREDENTIALS` switch, and anything else
/// (`encrypted` included — it is bound to a data source id and has no write path
/// for external targets) is a 400.
pub(crate) fn validate_credential_ref_value(
    value: Option<&Value>,
    allow_inline: bool,
) -> Result<(), ApiError> {
    let Some(value) = value else {
        return Ok(());
    };
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "env" | "vault" | "k8s" => Ok(()),
        "inline" => {
            if allow_inline {
                Ok(())
            } else {
                Err(ApiError::bad_request(
                    "inline credentials are only allowed in local tests (set PLATFORM_ALLOW_INLINE_CREDENTIALS=true)",
                ))
            }
        }
        other => Err(ApiError::bad_request(format!(
            "unknown credential reference type: `{other}`"
        ))),
    }
}

/// `POST /api/v1/datasources/test` — probe an **unsaved** data source using the
/// form's plaintext (optimization-plan §1.3). Same fields as create; `id` is
/// optional (generated for the probe when absent).
#[derive(Debug, Deserialize)]
pub struct DataSourceTestRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub db_type: DatabaseType,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<i32>,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential_ref: Option<Value>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub pool_config: Option<Value>,
    #[serde(default = "default_true")]
    pub readonly: bool,
    #[serde(default)]
    pub allowed_schemas: Vec<String>,
    #[serde(default)]
    pub ssh_tunnel: Option<SshTunnelUpsert>,
    #[serde(default)]
    pub ssh_password: Option<String>,
    #[serde(default)]
    pub ssh_private_key: Option<String>,
    #[serde(default)]
    pub ssh_private_key_passphrase: Option<String>,
}

impl DataSourceTestRequest {
    /// §47.3: the unsaved probe must enforce the same database rule as a save.
    pub fn validate_database(&self) -> Result<(), ApiError> {
        validate_datasource_database(self.db_type, self.database.as_deref())
    }
}

/// §47.3: MySQL has no server-side default database; a schemeless source would
/// only fail later with `missing_default_schema`. Reject it at the API edge.
fn validate_datasource_database(
    db_type: DatabaseType,
    database: Option<&str>,
) -> Result<(), ApiError> {
    if db_type == DatabaseType::Mysql && database.unwrap_or("").trim().is_empty() {
        return Err(ApiError::bad_request(
            "database is required for mysql data sources",
        ));
    }
    Ok(())
}

/// Enable / disable body for `PATCH /api/v1/datasources/:id`.
#[derive(Debug, Deserialize)]
pub struct StatusPatchRequest {
    pub status: DataSourceStatus,
}

/// A data source as returned by the API. Fields are listed explicitly (rather
/// than flattening the storage row) so internal columns such as
/// `credential_enc` / `key_version` never leak (§9.3).
#[derive(Debug, Serialize)]
pub struct DataSourceDto {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub db_type: DatabaseType,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub database: Option<String>,
    pub username: Option<String>,
    /// Opaque credential reference. An `encrypted` reference is reduced to its
    /// type tag — the ciphertext/nonce stay server-side.
    pub credential_ref: Value,
    pub pool_config: Value,
    pub readonly: bool,
    /// Whether the privileged write tool may target this source (§20.2).
    pub write_enabled: bool,
    pub allowed_schemas: Vec<String>,
    pub tags: Vec<String>,
    pub status: DataSourceStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Whether an encrypted credential is stored. The plaintext `password` is
    /// never echoed.
    pub has_password: bool,
    /// Jump-host config (§46.1). Never carries the secret.
    pub ssh_tunnel: Option<Value>,
    /// Whether an encrypted SSH secret is stored (§46.1).
    pub has_ssh_secret: bool,
    pub health: Option<HealthReport>,
}

/// `GET /api/v1/datasources/{id}/schema` query (§52).
#[derive(Debug, Deserialize)]
pub struct DataSourceSchemaQuery {
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    /// Comma-separated table names to restrict the page (§52, ≤100).
    #[serde(default)]
    pub tables: Option<String>,
}

/// One page of editor completion metadata (§52); never carries rows.
#[derive(Debug, Clone, Serialize)]
pub struct DataSourceSchemaDto {
    /// Schema actually used (resolved by the server when the query omitted it).
    pub schema: String,
    pub tables: Vec<SchemaTableDto>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaTableDto {
    pub name: String,
    pub columns: Vec<SchemaColumnDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaColumnDto {
    pub name: String,
    pub data_type: String,
}

/// `GET /api/v1/datasources/{id}/tables` (§53): all schema/table names, no columns.
#[derive(Debug, Clone, Serialize)]
pub struct DataSourceTablesDto {
    pub schemas: Vec<String>,
    pub tables: Vec<SchemaTableNameDto>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaTableNameDto {
    pub schema: String,
    pub name: String,
}

/// `POST /api/v1/datasources/{id}/docs/generate` body (§54.3).
#[derive(Debug, Default, Deserialize)]
pub struct DatasourceDocGenerateRequest {
    #[serde(default)]
    pub schemas: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    /// §56: opt in to model enrichment. Defaults to false.
    #[serde(default)]
    pub use_ai: bool,
}

/// `GET /api/v1/datasources/{id}/docs` payload (§54.2).
#[derive(Debug, Serialize)]
pub struct DatasourceDocsDto {
    pub published: Option<DocRevisionSummaryDto>,
    pub latest: Option<DocRevisionSummaryDto>,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocRevisionSummaryDto {
    pub revision_id: String,
    pub status: String,
    pub generator: String,
    pub table_count: i32,
    pub truncated: bool,
    pub created_at: DateTime<Utc>,
    pub published_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

/// `GET /api/v1/datasources/{id}/docs/revisions/{revision_id}` payload.
#[derive(Debug, Serialize)]
pub struct DatasourceDocRevisionDto {
    pub revision_id: String,
    pub status: String,
    pub generator: String,
    pub source_fingerprint: String,
    pub overview_md: String,
    pub table_count: i32,
    pub truncated: bool,
    pub model: Option<String>,
    pub prompt_version: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub published_at: Option<DateTime<Utc>>,
    pub tables: Vec<DocTableSummaryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocTableSummaryDto {
    pub schema: String,
    pub table: String,
    pub table_type: Option<String>,
    pub summary: String,
}

#[derive(Debug, Serialize)]
pub struct DatasourceDocTableDto {
    pub schema: String,
    pub table: String,
    pub content_md: String,
}

#[derive(Debug, Deserialize)]
pub struct DatasourceDocTableUpdateRequest {
    pub content_md: String,
}

#[derive(Debug, Serialize)]
pub struct DatasourceDocCheckDto {
    pub stale: bool,
    pub current_fingerprint: String,
    pub published_fingerprint: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DatasourceDocGenerateDto {
    pub revision_id: String,
    pub status: String,
}

impl DocRevisionSummaryDto {
    pub fn from_record(record: platform_storage::DocRevision) -> Self {
        Self {
            revision_id: record.id,
            status: record.status,
            generator: record.generator,
            table_count: record.table_count,
            truncated: record.truncated,
            created_at: record.created_at,
            published_at: record.published_at,
            error: record.error,
        }
    }
}

impl DatasourceDocRevisionDto {
    pub fn from_parts(
        record: platform_storage::DocRevision,
        tables: Vec<platform_storage::DocTableSummary>,
    ) -> Self {
        Self {
            revision_id: record.id,
            status: record.status,
            generator: record.generator,
            source_fingerprint: record.source_fingerprint,
            overview_md: record.overview_md,
            table_count: record.table_count,
            truncated: record.truncated,
            model: record.model,
            prompt_version: record.prompt_version,
            error: record.error,
            created_at: record.created_at,
            published_at: record.published_at,
            tables: tables
                .into_iter()
                .map(|table| DocTableSummaryDto {
                    schema: table.schema_name,
                    table: table.table_name,
                    table_type: table.table_type,
                    summary: table.summary,
                })
                .collect(),
        }
    }
}

impl DataSourceDto {
    pub fn from_record(record: DataSourceRecord, health: Option<HealthReport>) -> Self {
        let has_password = record.has_password();
        let has_ssh_secret = record.ssh_secret_enc.is_some();
        Self {
            id: record.id,
            tenant_id: record.tenant_id,
            name: record.name,
            db_type: record.db_type,
            host: record.host,
            port: record.port,
            database: record.database,
            username: record.username,
            credential_ref: redact_credential_ref(record.credential_ref),
            pool_config: record.pool_config,
            readonly: record.readonly,
            write_enabled: record.write_enabled,
            allowed_schemas: record.allowed_schemas,
            tags: record.tags,
            status: record.status,
            created_at: record.created_at,
            updated_at: record.updated_at,
            has_password,
            ssh_tunnel: record.ssh_tunnel,
            has_ssh_secret,
            health,
        }
    }
}

/// Reduce an `encrypted` credential reference to `{"type":"encrypted"}` so the
/// ciphertext/nonce never reach the client. `env`/`vault`/`k8s` references are
/// non-secret and returned unchanged.
fn redact_credential_ref(reference: Value) -> Value {
    let is_encrypted = reference
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t == "encrypted");
    if is_encrypted {
        json!({ "type": "encrypted" })
    } else {
        reference
    }
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ToolDescriptorDto {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    /// Declared structured-output shape (`docs/interfaces.md` §16.2), mirrored
    /// from the MCP `tools/list` descriptor. Absent for tools (and federated
    /// external tools) that declare none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct ToolCallRequest {
    #[serde(default)]
    pub arguments: Value,
}

// ---------------------------------------------------------------------------
// MCP resources / prompts (`docs/interfaces.md` §12 / §12.1)
// ---------------------------------------------------------------------------

/// `GET /api/v1/mcp/resources` payload — the materialised resources visible to
/// the caller (`items`) plus the per-source resource templates (`templates`).
/// Both reuse the frozen `McpCatalog` `ResourceSpec` shape (§12.1) so they
/// serialise straight through.
#[derive(Debug, Serialize)]
pub struct ResourcesDto {
    pub items: Vec<ResourceSpec>,
    pub templates: Vec<ResourceSpec>,
}

/// `POST /api/v1/mcp/resources/read` body.
#[derive(Debug, Deserialize)]
pub struct ReadResourceRequest {
    pub uri: String,
}

/// `GET /api/v1/mcp/prompts` payload — the (global) prompt templates.
#[derive(Debug, Serialize)]
pub struct PromptsDto {
    pub items: Vec<PromptSpec>,
}

/// `POST /api/v1/mcp/prompts/{name}/render` body. `arguments` carries the
/// template's named parameters (`datasource_id`, `schema`, `table`, `sql`, …).
#[derive(Debug, Deserialize)]
pub struct RenderPromptRequest {
    #[serde(default)]
    pub arguments: Value,
}

// ---------------------------------------------------------------------------
// SQL read-only precheck (`docs/interfaces.md` §15.1)
// ---------------------------------------------------------------------------

/// `POST /api/v1/mcp/sql/precheck` body. `datasource_id` only selects the SQL
/// dialect for the guard; the statement is never executed.
#[derive(Debug, Deserialize)]
pub struct SqlPrecheckRequest {
    pub datasource_id: String,
    pub sql: String,
}

/// `POST /api/v1/mcp/sql/precheck` payload. Always HTTP 200 (a missing data
/// source is the only `404`): the guard either allows the statement
/// (`allowed: true`, no `reason`) or reports why it was rejected.
#[derive(Debug, Serialize)]
pub struct SqlPrecheckResult {
    pub allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExternalTargetRequest {
    pub name: String,
    pub url: String,
    pub transport: platform_storage::ExternalTransport,
    #[serde(default)]
    pub auth_ref: Option<Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl ExternalTargetRequest {
    /// Entry validation for `POST /api/v1/mcp/external` (interfaces §18.3).
    ///
    /// A rejected request is a 400 *before* anything is persisted, so a bad
    /// target never reaches the refresh path.
    pub fn validate(&self, allow_inline_credentials: bool) -> Result<(), ApiError> {
        if matches!(self.transport, platform_storage::ExternalTransport::Stdio) {
            return Err(ApiError::bad_request(
                "stdio transport is not supported yet; register an http target",
            ));
        }
        if !platform_gateway::valid_target_name(&self.name) {
            return Err(ApiError::bad_request(format!(
                "invalid target name `{}`: expected ^[a-z0-9][a-z0-9_-]{{0,63}}$",
                self.name
            )));
        }
        if !(self.url.starts_with("http://") || self.url.starts_with("https://")) {
            return Err(ApiError::bad_request(format!(
                "invalid url `{}`: only http and https are supported",
                self.url
            )));
        }
        validate_credential_ref_value(self.auth_ref.as_ref(), allow_inline_credentials)
    }
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// `GET /api/v1/audit/logs?page=&page_size=&from=&to=&tool=&status=&sort_by=&order=`.
#[derive(Debug, Deserialize)]
pub struct AuditQueryParams {
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// Exact match on `audit_logs.datasource_id` (§19.4 #4).
    #[serde(default)]
    pub datasource_id: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
    /// Whitelisted column (§2.1); see [`platform_storage::AuditSort`].
    #[serde(default)]
    pub sort_by: Option<String>,
    /// `asc` / `desc` (default `desc`).
    #[serde(default)]
    pub order: Option<String>,
}

/// `GET /api/v1/admin-changes` query string (interfaces §22.3).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdminChangeQueryParams {
    /// Exact action filter, e.g. `user.role`.
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// `PUT /api/v1/settings` body: a flat map of managed keys to JSON values.
#[derive(Debug, Deserialize)]
pub struct SettingsUpdateRequest {
    pub settings: std::collections::BTreeMap<String, Value>,
}

// ---------------------------------------------------------------------------
// Tool policies (`docs/interfaces.md` §10)
// ---------------------------------------------------------------------------

/// Response for `GET`/`PUT /api/v1/mcp/tools/{name}/policy`.
///
/// `policy` is the *composed* policy: a stored row wins, otherwise the global
/// defaults are reported, so the frontend can render a form directly.
#[derive(Debug, Serialize)]
pub struct ToolPolicyDto {
    /// The qualified tool name addressed by the request.
    pub name: String,
    pub datasource_id: String,
    /// The bare tool name (`list_tables`, …).
    pub tool: String,
    pub enabled: bool,
    pub max_rows: Option<usize>,
    pub max_bytes: Option<u64>,
    pub timeout_secs: Option<u64>,
    pub confirm_required: bool,
    pub qps: Option<u32>,
    /// Per-tool daily call budget; `None` means "no daily limit".
    pub daily_quota: Option<u64>,
}

impl ToolPolicyDto {
    pub fn new(name: &str, datasource_id: &str, tool: &str, policy: &ToolPolicy) -> Self {
        Self {
            name: name.to_string(),
            datasource_id: datasource_id.to_string(),
            tool: tool.to_string(),
            enabled: policy.enabled,
            max_rows: policy.max_rows,
            max_bytes: policy.max_bytes,
            timeout_secs: policy.timeout_secs,
            confirm_required: policy.confirm_required,
            qps: policy.qps,
            daily_quota: policy.daily_quota,
        }
    }
}

/// `PUT /api/v1/mcp/tools/{name}/policy` body — a full overwrite (`PUT` is not a
/// merge). Omit a limit to fall back to the global default.
#[derive(Debug, Deserialize)]
pub struct ToolPolicyRequest {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub max_rows: Option<usize>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub confirm_required: bool,
    #[serde(default)]
    pub qps: Option<u32>,
    #[serde(default)]
    pub daily_quota: Option<u64>,
}

impl ToolPolicyRequest {
    /// Validate before anything is persisted. A zero in any limit is
    /// meaningless (and a zero timeout would expire instantly), so it is a 400
    /// rather than a silently clamped value.
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.max_rows == Some(0) {
            return Err(ApiError::bad_request("max_rows must be greater than 0"));
        }
        if self.max_bytes == Some(0) {
            return Err(ApiError::bad_request("max_bytes must be greater than 0"));
        }
        if self.timeout_secs == Some(0) {
            return Err(ApiError::bad_request("timeout_secs must be greater than 0"));
        }
        if self.qps == Some(0) {
            return Err(ApiError::bad_request(
                "qps must be greater than 0 (omit it for no per-tool limit)",
            ));
        }
        if self.daily_quota == Some(0) {
            return Err(ApiError::bad_request(
                "daily_quota must be greater than 0 (omit it for no daily limit)",
            ));
        }
        Ok(())
    }

    pub fn into_policy(self) -> ToolPolicy {
        ToolPolicy {
            enabled: self.enabled,
            max_rows: self.max_rows,
            max_bytes: self.max_bytes,
            timeout_secs: self.timeout_secs,
            confirm_required: self.confirm_required,
            qps: self.qps,
            daily_quota: self.daily_quota,
        }
    }
}

// ---------------------------------------------------------------------------
// Role grants (`docs/interfaces.md` §11)
// ---------------------------------------------------------------------------

/// One grant, in both the request body and the response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantDto {
    /// `datasource` | `tool` | `operation`.
    pub kind: String,
    /// Data source id, bare tool name, or permission wire name.
    pub target: String,
    pub allow: bool,
}

impl GrantDto {
    /// Validate and convert to the shared type.
    ///
    /// A bad `kind`, an unknown `operation` target or an unknown tool name is a
    /// **400**: a typo must never be stored, because an operation typo would
    /// silently fail closed and a tool typo would silently do nothing.
    /// `datasource` targets are not existence-checked — a grant may legitimately
    /// be written before the data source exists.
    pub fn to_grant(&self) -> Result<Grant, ApiError> {
        let kind = GrantKind::from_str(&self.kind)
            .map_err(|_| ApiError::bad_request(format!("unknown grant kind: `{}`", self.kind)))?;

        match kind {
            GrantKind::Operation => {
                Permission::from_str(&self.target).map_err(|_| {
                    ApiError::bad_request(format!(
                        "unknown operation `{}` (expected one of: {})",
                        self.target,
                        Permission::ALL
                            .iter()
                            .map(|p| p.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                })?;
            }
            GrantKind::Tool => {
                if !BASE_TOOLS.contains(&self.target.as_str()) {
                    return Err(ApiError::bad_request(format!(
                        "unknown tool `{}` (expected one of: {})",
                        self.target,
                        BASE_TOOLS.join(", ")
                    )));
                }
            }
            GrantKind::Datasource => {}
        }

        Ok(Grant::new(kind, self.target.clone(), self.allow))
    }
}

/// `PUT /api/v1/roles/{role}/grants` body — a **wholesale replacement** of that
/// role's grants. An empty array clears them (behaviour returns to the §BE-08
/// matrix).
#[derive(Debug, Deserialize)]
pub struct RoleGrantsRequest {
    #[serde(default)]
    pub grants: Vec<GrantDto>,
}

/// Response of `GET`/`PUT /api/v1/roles/{role}/grants`.
#[derive(Debug, Serialize)]
pub struct RoleGrantsDto {
    pub role: String,
    pub grants: Vec<GrantDto>,
}

/// Query for `GET /api/v1/usage` (§24.1).
#[derive(Debug, Deserialize)]
pub struct UsageQuery {
    #[serde(default)]
    pub days: Option<u32>,
}

/// One `{name, calls}` bucket of a usage breakdown (§24.1).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct UsageBucketDto {
    pub name: String,
    pub calls: u64,
}

/// Response of `GET /api/v1/usage` (§24.1).
#[derive(Debug, Serialize)]
pub struct UsageSummaryDto {
    pub days: u32,
    pub from: String,
    pub to: String,
    pub total: u64,
    pub by_day: Vec<UsageBucketDto>,
    pub by_tool: Vec<UsageBucketDto>,
    pub by_datasource: Vec<UsageBucketDto>,
}

impl UsageSummaryDto {
    pub fn new(days: u32, from: NaiveDate, to: NaiveDate, summary: UsageSummary) -> Self {
        let bucket = |item: platform_storage::UsageBucket| UsageBucketDto {
            name: item.name,
            calls: item.calls,
        };
        Self {
            days,
            from: from.to_string(),
            to: to.to_string(),
            total: summary.total,
            by_day: summary.by_day.into_iter().map(bucket).collect(),
            by_tool: summary.by_tool.into_iter().map(bucket).collect(),
            by_datasource: summary.by_datasource.into_iter().map(bucket).collect(),
        }
    }
}

/// `GET /api/v1/platform/tenants/overview` query (§29.1).
#[derive(Debug, Deserialize)]
pub struct TenantOverviewQuery {
    #[serde(default)]
    pub days: Option<u32>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
}

/// `usage` sub-object of one overview row (§29.2).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct TenantUsageDto {
    pub calls: i64,
}

/// One tenant's counts in the platform overview (§29.2).
///
/// This field set **is** the contract's whitelist: `platform-admin/tests/`
/// `platform_overview_http.rs` asserts the key set verbatim, so adding a field
/// is a contract change (§29.3), not an implementation detail.
#[derive(Debug, Serialize)]
pub struct TenantOverviewDto {
    pub tenant_id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub datasources: i64,
    pub users: i64,
    pub api_keys: i64,
    pub mcp_targets: i64,
    pub usage: TenantUsageDto,
    pub last_admin_change_at: Option<DateTime<Utc>>,
}

impl From<TenantOverview> for TenantOverviewDto {
    fn from(row: TenantOverview) -> Self {
        Self {
            tenant_id: row.tenant_id,
            name: row.name,
            created_at: row.created_at,
            datasources: row.datasources,
            users: row.users,
            api_keys: row.api_keys,
            mcp_targets: row.mcp_targets,
            usage: TenantUsageDto { calls: row.calls },
            last_admin_change_at: row.last_admin_change_at,
        }
    }
}

/// `GET /api/v1/dashboard/summary?days=<1..=90>` query (§33.1).
#[derive(Debug, Deserialize)]
pub struct DashboardQuery {
    #[serde(default)]
    pub days: Option<u32>,
}

/// One UTC day in the dashboard trend (§33.2).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct DashboardDayDto {
    pub date: String,
    pub calls: i64,
    pub failed: i64,
    pub avg_duration_ms: i64,
}

/// Response of `GET /api/v1/dashboard/summary` (§33.2).
#[derive(Debug, Serialize)]
pub struct DashboardSummaryDto {
    pub days: u32,
    pub from: String,
    pub to: String,
    pub today_calls: i64,
    pub total_calls: i64,
    pub failed_calls: i64,
    pub avg_duration_ms: i64,
    pub by_day: Vec<DashboardDayDto>,
}

/// Body of `POST /api/v1/platform/support-sessions` (§30.2).
#[derive(Debug, Deserialize)]
pub struct OpenSupportSessionRequest {
    pub tenant_id: String,
    pub reason: String,
    #[serde(default)]
    pub ttl_secs: Option<i64>,
}

/// One support window on the wire (§30.2).
#[derive(Debug, Serialize)]
pub struct SupportSessionDto {
    pub id: String,
    pub target_tenant: String,
    pub reason: String,
    pub expires_at: DateTime<Utc>,
    /// Requested length; derived from the stored timestamps on reads.
    pub ttl_secs: i64,
}

impl From<SupportSession> for SupportSessionDto {
    fn from(row: SupportSession) -> Self {
        Self {
            ttl_secs: (row.expires_at - row.created_at).num_seconds(),
            id: row.id,
            target_tenant: row.target_tenant,
            reason: row.reason,
            expires_at: row.expires_at,
        }
    }
}

/// Envelope of `GET /api/v1/platform/tenants/overview` (§29.2): the §2 paging
/// fields plus the window they were computed over.
#[derive(Debug, Serialize)]
pub struct TenantOverviewPage {
    pub days: u32,
    pub from: String,
    pub to: String,
    #[serde(flatten)]
    pub page: PageResult<TenantOverviewDto>,
}

impl TenantOverviewPage {
    pub fn new(
        days: u32,
        from: NaiveDate,
        to: NaiveDate,
        page: PageResult<TenantOverviewDto>,
    ) -> Self {
        Self {
            days,
            from: from.to_string(),
            to: to.to_string(),
            page,
        }
    }
}

/// One entry of the `PUT /api/v1/datasources/{id}/column-masks` body (§25.3).
#[derive(Debug, Deserialize)]
pub struct ColumnMaskEntry {
    pub column: String,
    pub strategy: String,
}

/// Body of `PUT /api/v1/datasources/{id}/column-masks`.
#[derive(Debug, Deserialize)]
pub struct ColumnMaskUpdate {
    #[serde(default)]
    pub masks: Vec<ColumnMaskEntry>,
}

/// Body of `POST /api/v1/datasources/{id}/column-masks/preview` (§25.8).
#[derive(Debug, Deserialize)]
pub struct ColumnMaskPreviewRequest {
    pub column: String,
    pub value: String,
    /// Omit to preview the **saved** strategy for `column`; pass one to preview a
    /// strategy that has not been persisted yet (the drawer's whole point).
    #[serde(default)]
    pub strategy: Option<String>,
}

/// Response of `POST /api/v1/datasources/{id}/column-masks/preview` (§25.8).
#[derive(Debug, Serialize)]
pub struct ColumnMaskPreviewDto {
    pub column: String,
    pub strategy: String,
    /// Exactly what a caller would receive for this cell (§25.2).
    pub masked: Value,
}

impl ColumnMaskUpdate {
    /// Validate + normalise. Column names are stored lowercase (§25.1) and
    /// duplicates (case-insensitive) are rejected rather than silently merged.
    pub fn into_masks(self) -> Result<Vec<ColumnMask>, ApiError> {
        normalize_mask_entries(self.masks)
    }
}

/// Shared by per-source masks and policy sets: trim, lowercase, reject empty /
/// duplicate columns and unknown strategies (§25.3 / §37.2).
pub fn normalize_mask_entries(entries: Vec<ColumnMaskEntry>) -> Result<Vec<ColumnMask>, ApiError> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let column = entry.column.trim();
        if column.is_empty() {
            return Err(ApiError::bad_request("`column` must not be empty"));
        }
        let normalised = column.to_ascii_lowercase();
        if !seen.insert(normalised.clone()) {
            return Err(ApiError::bad_request(format!(
                "duplicate column `{column}`"
            )));
        }
        let strategy = MaskStrategy::parse(entry.strategy.trim()).ok_or_else(|| {
            ApiError::bad_request(format!("unknown mask strategy `{}`", entry.strategy))
        })?;
        out.push(ColumnMask {
            column: normalised,
            strategy,
            updated_at: None,
        });
    }
    Ok(out)
}

/// One stored mask, as returned by the API.
#[derive(Debug, Serialize)]
pub struct ColumnMaskDto {
    pub column: String,
    pub strategy: String,
}

impl From<ColumnMask> for ColumnMaskDto {
    fn from(mask: ColumnMask) -> Self {
        Self {
            column: mask.column,
            strategy: mask.strategy.as_str().to_string(),
        }
    }
}

/// Response of the GET / PUT endpoints (§25.3).
#[derive(Debug, Serialize)]
pub struct ColumnMaskListDto {
    pub items: Vec<ColumnMaskDto>,
}

/// `POST /api/v1/datasources/{id}/mask-suggestions` body (§55.1).
#[derive(Debug, Default, Deserialize)]
pub struct MaskSuggestionQuery {
    #[serde(default)]
    pub schemas: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    /// §56: ask the model for columns the rules did not match.
    #[serde(default)]
    pub use_ai: bool,
}

#[derive(Debug, Serialize)]
pub struct MaskSuggestionsDto {
    pub items: Vec<MaskSuggestionDto>,
    pub truncated: bool,
    /// §56: stable `ai_*` code when AI was requested but failed; `null` otherwise.
    pub ai_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MaskSuggestionDto {
    pub column: String,
    pub occurrences: Vec<MaskSuggestionOccurrenceDto>,
    pub suggested_strategy: String,
    pub current_strategy: Option<String>,
    pub confidence: String,
    pub source: String,
    pub reason: String,
    pub conflict: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaskSuggestionOccurrenceDto {
    pub schema: String,
    pub table: String,
    pub data_type: String,
    pub comment: Option<String>,
}

/// `POST /api/v1/datasources/{id}/mask-suggestions/apply` body (§55.3).
#[derive(Debug, Deserialize)]
pub struct MaskSuggestionApplyRequest {
    #[serde(default)]
    pub items: Vec<ColumnMaskEntry>,
}
/// Response of `GET /api/v1/users/{id}/permissions` (§27.1).
#[derive(Debug, Serialize)]
pub struct PermissionPreviewDto {
    pub user_id: String,
    pub tenant_id: String,
    pub role: String,
    pub operations: Vec<String>,
    pub tools: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_storage::{AuditSort, DataSourceSort, TenantSort, UserSort};

    /// §2.1: every endpoint exposes exactly this whitelist, and only it.
    #[test]
    fn sort_whitelists_match_the_frozen_contract() {
        fn names<F: Copy>(list: &[(&str, F)]) -> Vec<String> {
            list.iter().map(|(name, _)| (*name).to_string()).collect()
        }
        assert_eq!(
            names(UserSort::WHITELIST),
            vec!["username", "role", "created_at"]
        );
        assert_eq!(names(TenantSort::WHITELIST), vec!["name", "created_at"]);
        assert_eq!(
            names(DataSourceSort::WHITELIST),
            vec!["name", "db_type", "status", "created_at"]
        );
        assert_eq!(
            names(AuditSort::WHITELIST),
            vec![
                "created_at",
                "tool_name",
                "status",
                "duration_ms",
                "result_rows"
            ]
        );
    }

    #[test]
    fn parse_sort_defaults_to_desc_and_accepts_asc() {
        let asc = parse_sort(Some("username"), Some("asc"), UserSort::WHITELIST)
            .expect("whitelisted field")
            .expect("some sort");
        assert_eq!(asc.field, UserSort::Username);
        assert_eq!(asc.direction, SortDirection::Asc);

        // `order` omitted / empty ⇒ desc (the contract default).
        for order in [None, Some(""), Some("desc")] {
            let desc = parse_sort(Some("created_at"), order, UserSort::WHITELIST)
                .expect("whitelisted field")
                .expect("some sort");
            assert_eq!(desc.direction, SortDirection::Desc);
        }
    }

    #[test]
    fn parse_sort_rejects_unknown_field_and_direction_with_400() {
        let bad_field = parse_sort(Some("password_hash"), None, UserSort::WHITELIST)
            .expect_err("not whitelisted");
        assert_eq!((bad_field.status, bad_field.code), (400, 400));
        assert!(bad_field.message.contains("sort_by"));

        let bad_order = parse_sort(Some("username"), Some("sideways"), UserSort::WHITELIST)
            .expect_err("not a direction");
        assert_eq!((bad_order.status, bad_order.code), (400, 400));
        assert!(bad_order.message.contains("order"));
    }

    /// No `sort_by` ⇒ the endpoint's existing default order; a stray `order`
    /// alone must not become a sort (backwards compatibility).
    #[test]
    fn missing_sort_by_keeps_default_order() {
        assert!(parse_sort(None, Some("asc"), UserSort::WHITELIST)
            .expect("no sort requested")
            .is_none());
        assert!(parse_sort(Some("   "), Some("asc"), UserSort::WHITELIST)
            .expect("blank sort_by is absent")
            .is_none());
    }

    fn grant(kind: &str, target: &str) -> GrantDto {
        GrantDto {
            kind: kind.into(),
            target: target.into(),
            allow: true,
        }
    }

    #[test]
    fn well_formed_grants_convert() {
        assert!(grant("datasource", "prod-pg").to_grant().is_ok());
        assert!(grant("operation", "audit:read").to_grant().is_ok());
        assert!(grant("tool", "execute_query").to_grant().is_ok());

        let converted = grant("tool", "execute_query").to_grant().unwrap();
        assert_eq!(converted.kind, GrantKind::Tool);
        assert_eq!(converted.target, "execute_query");
    }

    #[test]
    fn malformed_grants_are_rejected_as_client_errors() {
        // Unknown kind.
        assert!(grant("table", "x").to_grant().is_err());
        // Unknown operation — would silently fail closed if stored.
        assert!(grant("operation", "audit:write").to_grant().is_err());
        // Unknown tool — would silently do nothing if stored.
        assert!(grant("tool", "drop_table").to_grant().is_err());
    }

    #[test]
    fn unknown_datasource_targets_are_allowed_forward_compatibility() {
        // A grant may legitimately be written before the data source exists.
        assert!(grant("datasource", "not-created-yet").to_grant().is_ok());
    }

    #[test]
    fn paging_is_clamped() {
        assert_eq!(normalize_paging(None, None), (1, 20, 0));
        assert_eq!(normalize_paging(Some(0), Some(0)), (1, 1, 0));
        assert_eq!(normalize_paging(Some(3), Some(1000)), (3, 100, 200));
    }

    /// §12.1 froze the resources payload as `{ items, templates }`; the console
    /// renders both lists, so the keys must not drift.
    #[test]
    fn resources_payload_exposes_items_and_templates() {
        let spec = |uri: &str| ResourceSpec {
            uri: uri.into(),
            name: "prod-pg schemas".into(),
            description: "d".into(),
            mime_type: "application/json".into(),
        };
        let dto = ResourcesDto {
            items: vec![spec("db://prod-pg/schemas")],
            templates: vec![spec("db://prod-pg/table/{schema}/{table}/ddl")],
        };
        let value = serde_json::to_value(&dto).unwrap();

        assert_eq!(value["items"][0]["uri"], "db://prod-pg/schemas");
        assert_eq!(value["items"][0]["mime_type"], "application/json");
        assert_eq!(
            value["templates"][0]["uri"],
            "db://prod-pg/table/{schema}/{table}/ddl"
        );
    }

    /// §12.1 froze the prompts payload as `{ items }`.
    #[test]
    fn prompts_payload_exposes_items() {
        let dto = PromptsDto {
            items: vec![PromptSpec {
                name: "analyze_table".into(),
                description: "d".into(),
                arguments: vec![],
            }],
        };
        let value = serde_json::to_value(&dto).unwrap();
        assert_eq!(value["items"][0]["name"], "analyze_table");
    }

    #[test]
    fn inline_credential_is_rejected() {
        let req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: Some(serde_json::json!({"type": "inline", "value": "hunter2"})),
            password: None,
            pool_config: None,
            readonly: true,
            write_enabled: false,
            allowed_schemas: vec![],
            tags: Vec::new(),
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
        };
        assert!(req.validate_credential_ref(false).is_err());
    }

    #[test]
    fn env_credential_is_accepted() {
        let req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: Some(serde_json::json!({"type": "env", "var": "PG_PASSWORD"})),
            password: None,
            pool_config: None,
            readonly: true,
            write_enabled: false,
            allowed_schemas: vec![],
            tags: Vec::new(),
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
        };
        assert!(req.validate_credential_ref(false).is_ok());
    }

    #[test]
    fn password_presence_ignores_empty_string() {
        let mut req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: None,
            password: None,
            pool_config: None,
            readonly: true,
            write_enabled: false,
            allowed_schemas: vec![],
            tags: Vec::new(),
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
        };
        assert_eq!(req.password(), None);
        req.password = Some(String::new());
        assert_eq!(req.password(), None, "empty password means 'no change'");
        req.password = Some("s3cret".into());
        assert_eq!(req.password(), Some("s3cret"));
    }

    #[test]
    fn absent_credential_ref_is_accepted_by_ref_check() {
        let req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: None,
            password: Some("p".into()),
            pool_config: None,
            readonly: true,
            write_enabled: false,
            allowed_schemas: vec![],
            tags: Vec::new(),
            ssh_tunnel: None,
            ssh_password: None,
            ssh_private_key: None,
            ssh_private_key_passphrase: None,
        };
        assert!(req.validate_credential_ref(false).is_ok());
    }

    fn record_with(credential_ref: Value, encrypted: bool) -> DataSourceRecord {
        DataSourceRecord {
            id: "ds-a".into(),
            tenant_id: "t1".into(),
            name: "Analytics".into(),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("analytics".into()),
            username: Some("reader".into()),
            credential_ref,
            credential_enc: encrypted.then(|| "cipher".to_string()),
            key_version: encrypted.then_some(1),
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
    fn dto_redacts_encrypted_credential_and_hides_internal_columns() {
        let record = record_with(
            serde_json::json!({
                "type": "encrypted",
                "ciphertext": "Y2lwaGVy",
                "nonce": "bm9uY2U",
                "key_version": 1
            }),
            true,
        );
        let dto = DataSourceDto::from_record(record, None);
        let value = serde_json::to_value(&dto).unwrap();

        assert_eq!(value["has_password"], true);
        assert_eq!(value["credential_ref"], json!({ "type": "encrypted" }));
        assert!(
            value.get("credential_enc").is_none(),
            "must not expose credential_enc"
        );
        assert!(
            value.get("key_version").is_none(),
            "must not expose key_version"
        );

        let text = value.to_string();
        assert!(!text.contains("ciphertext"), "ciphertext leaked: {text}");
        assert!(!text.contains("nonce"), "nonce leaked: {text}");
    }

    #[test]
    fn dto_keeps_env_ref_and_reports_no_password() {
        let record = record_with(serde_json::json!({"type": "env", "var": "PG_PW"}), false);
        let dto = DataSourceDto::from_record(record, None);
        let value = serde_json::to_value(&dto).unwrap();

        assert_eq!(value["has_password"], false);
        assert_eq!(
            value["credential_ref"],
            json!({"type": "env", "var": "PG_PW"})
        );
        assert_eq!(value["host"], "pg.internal");
        assert_eq!(value["port"], 5432);
    }

    // --- external MCP target entry validation (interfaces §18.3) ---------

    fn external_request(name: &str, url: &str) -> ExternalTargetRequest {
        ExternalTargetRequest {
            name: name.into(),
            url: url.into(),
            transport: platform_storage::ExternalTransport::Http,
            auth_ref: None,
            enabled: true,
        }
    }

    #[test]
    fn external_target_accepts_a_well_formed_http_target() {
        let req = external_request("ext-01", "https://mcp.example.com/mcp");
        assert!(req.validate(false).is_ok());
    }

    #[test]
    fn external_target_rejects_stdio() {
        let mut req = external_request("ext", "http://127.0.0.1:9000/mcp");
        req.transport = platform_storage::ExternalTransport::Stdio;
        let err = req.validate(false).unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("stdio"), "got: {}", err.message);
    }

    #[test]
    fn external_target_rejects_names_outside_the_frozen_regex() {
        let too_long = "a".repeat(65);
        for bad in ["", "Ext", "_ext", "ext.a", too_long.as_str()] {
            let err = external_request(bad, "http://127.0.0.1:9000/mcp")
                .validate(false)
                .unwrap_err();
            assert_eq!(err.status, 400, "name {bad:?} should be rejected");
        }
        assert!(external_request("ext_01-a", "http://127.0.0.1:9000/mcp")
            .validate(false)
            .is_ok());
    }

    #[test]
    fn external_target_rejects_a_non_http_url() {
        let err = external_request("ext", "ftp://example.com/mcp")
            .validate(false)
            .unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("http"), "got: {}", err.message);
    }

    #[test]
    fn external_target_rejects_inline_credentials_when_the_switch_is_off() {
        let mut req = external_request("ext", "http://127.0.0.1:9000/mcp");
        req.auth_ref = Some(serde_json::json!({"type": "inline", "value": "hunter2"}));
        assert_eq!(req.validate(false).unwrap_err().status, 400);
        // The single existing switch still governs, it is not duplicated.
        assert!(req.validate(true).is_ok());
    }

    #[test]
    fn external_target_rejects_encrypted_and_env_is_accepted() {
        let mut req = external_request("ext", "http://127.0.0.1:9000/mcp");
        req.auth_ref = Some(serde_json::json!({
            "type": "encrypted",
            "ciphertext": "AAAA",
            "nonce": "BBBB",
            "key_version": 1
        }));
        assert_eq!(req.validate(true).unwrap_err().status, 400);

        req.auth_ref = Some(serde_json::json!({"type": "env", "var": "EXT_MCP_TOKEN"}));
        assert!(req.validate(false).is_ok());
    }
}

/// Upper bounds for tags (§36.1).
pub const MAX_TAGS_PER_SOURCE: usize = 20;
pub const MAX_TAG_CHARS: usize = 32;

/// Normalise a tag list: trim, lowercase, reject empties / commas / duplicates.
pub fn normalize_tags(raw: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for raw_tag in raw {
        let tag = raw_tag.trim().to_lowercase();
        if tag.is_empty() {
            return Err(ApiError::bad_request("tag must not be empty"));
        }
        if tag.chars().count() > MAX_TAG_CHARS {
            return Err(ApiError::bad_request(format!(
                "tag `{tag}` exceeds {MAX_TAG_CHARS} characters"
            )));
        }
        if tag.contains(',') || tag.contains('\n') || tag.contains('\r') {
            return Err(ApiError::bad_request(format!(
                "tag `{tag}` must not contain commas or newlines"
            )));
        }
        if out.contains(&tag) {
            return Err(ApiError::bad_request(format!("duplicate tag `{tag}`")));
        }
        out.push(tag);
    }
    if out.len() > MAX_TAGS_PER_SOURCE {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_TAGS_PER_SOURCE} tags per data source"
        )));
    }
    Ok(out)
}

/// Parse the `?tags=a,b` filter (§36.2). Missing or empty means "no filter".
pub fn parse_tag_filter(raw: Option<&str>) -> Result<Vec<String>, ApiError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let parts: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToString::to_string)
        .collect();
    normalize_tags(&parts)
}

/// One entry of `GET /api/v1/tags` (§36.2).
#[derive(Debug, Serialize)]
pub struct TagDto {
    pub name: String,
    pub datasource_count: i64,
}

/// `GET /api/v1/tags` body.
#[derive(Debug, Serialize)]
pub struct TagListDto {
    pub items: Vec<TagDto>,
}

/// `PUT /api/v1/tags/{name}` body.
#[derive(Debug, Deserialize)]
pub struct RenameTagRequest {
    pub new_name: String,
}

/// `DELETE /api/v1/tags/{name}` query.
#[derive(Debug, Deserialize)]
pub struct DeleteTagQuery {
    #[serde(default)]
    pub force: bool,
}

#[cfg(test)]
mod tag_normalisation_tests {
    use super::*;

    #[test]
    fn normalises_trim_and_lowercase() {
        let out = normalize_tags(&["  Prod ".into(), "CORE".into()]).unwrap();
        assert_eq!(out, vec!["prod".to_string(), "core".to_string()]);
    }

    #[test]
    fn rejects_empty_duplicate_and_oversized() {
        assert!(normalize_tags(&["   ".into()]).is_err());
        assert!(normalize_tags(&["a".into(), "A".into()]).is_err());
        assert!(normalize_tags(&["x".repeat(33)]).is_err());
        let many: Vec<String> = (0..21).map(|i| format!("t{i}")).collect();
        assert!(normalize_tags(&many).is_err());
    }

    #[test]
    fn parses_and_filter() {
        assert!(parse_tag_filter(None).unwrap().is_empty());
        assert!(parse_tag_filter(Some("   ")).unwrap().is_empty());
        assert_eq!(
            parse_tag_filter(Some("Prod, core")).unwrap(),
            vec!["prod".to_string(), "core".to_string()]
        );
        assert!(parse_tag_filter(Some("a,a")).is_err());
    }
}

#[cfg(test)]
mod api_key_patch_tests {
    use super::*;

    #[test]
    fn patch_tells_absent_from_explicit_null_expiry() {
        let absent: UpdateApiKeyRequest = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(absent.expires_at.is_none());

        let null: UpdateApiKeyRequest = serde_json::from_str(r#"{"expires_at":null}"#).unwrap();
        assert!(matches!(null.expires_at, Some(None)));

        let at: UpdateApiKeyRequest =
            serde_json::from_str(r#"{"expires_at":"2027-01-01T00:00:00Z"}"#).unwrap();
        assert!(matches!(at.expires_at, Some(Some(_))));
    }
}

/// `POST/PUT /api/v1/mask-policies` body (§37.2).
#[derive(Debug, Deserialize)]
pub struct MaskPolicyUpsert {
    pub name: String,
    #[serde(default)]
    pub rules: Vec<ColumnMaskEntry>,
}

impl MaskPolicyUpsert {
    /// `name` is trimmed, 1..=64 chars; rules use the §25.3 validator.
    pub fn into_parts(self) -> Result<(String, Vec<ColumnMask>), ApiError> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::bad_request("`name` must not be empty"));
        }
        if name.chars().count() > 64 {
            return Err(ApiError::bad_request(
                "`name` must be at most 64 characters",
            ));
        }
        Ok((name, normalize_mask_entries(self.rules)?))
    }
}

/// One policy with its rules.
#[derive(Debug, Serialize)]
pub struct MaskPolicyDto {
    pub id: String,
    pub name: String,
    pub rules: Vec<ColumnMaskDto>,
    pub updated_at: DateTime<Utc>,
}

impl From<platform_storage::MaskPolicy> for MaskPolicyDto {
    fn from(policy: platform_storage::MaskPolicy) -> Self {
        Self {
            id: policy.id,
            name: policy.name,
            rules: policy.rules.into_iter().map(ColumnMaskDto::from).collect(),
            updated_at: policy.updated_at,
        }
    }
}

/// List row: rule count only.
#[derive(Debug, Serialize)]
pub struct MaskPolicySummaryDto {
    pub id: String,
    pub name: String,
    pub rule_count: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct MaskPolicyListDto {
    pub items: Vec<MaskPolicySummaryDto>,
}

/// `PUT /api/v1/datasources/{id}/mask-policy` body; `null` unbinds.
#[derive(Debug, Deserialize)]
pub struct BindMaskPolicyRequest {
    #[serde(default)]
    pub policy_id: Option<String>,
}

/// `GET /api/v1/datasources/{id}/mask-policy` response.
#[derive(Debug, Serialize)]
pub struct MaskPolicyBindingDto {
    pub policy_id: Option<String>,
}

#[cfg(test)]
mod database_validation_tests {
    use super::*;

    /// §47.3: only MySQL is forced to name a database; PG/SQLite keep their
    /// existing rules (SQLite is validated in `DataSourceSpec::validate`).
    #[test]
    fn mysql_requires_a_database() {
        assert!(validate_datasource_database(DatabaseType::Mysql, None).is_err());
        assert!(validate_datasource_database(DatabaseType::Mysql, Some("  ")).is_err());
        assert!(validate_datasource_database(DatabaseType::Mysql, Some("bgmw1.0")).is_ok());
        assert!(validate_datasource_database(DatabaseType::Postgres, None).is_ok());
        assert!(validate_datasource_database(DatabaseType::Sqlite, None).is_ok());
    }
}
