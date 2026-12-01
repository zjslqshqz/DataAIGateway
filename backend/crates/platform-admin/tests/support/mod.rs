//! Minimal HTTP test harness for the `platform-admin` REST API (C1).
//!
//! `docs/progress.md` §7.9 noted that the SQL-precheck endpoint had no HTTP-level
//! regression because standing up a real instance meant hand-assembling an
//! `AppConfig`, a master key and the 15-argument [`AdminState`]. This module
//! removes that cost so individual tests can drive the *real* router:
//!
//! * The platform DB pool is **lazy** ([`lazy_pool`]): building the state never
//!   opens a connection, so tests whose code path rejects before any storage
//!   access (e.g. the `403` branch) need no Postgres and run in a plain
//!   `cargo test`.
//! * Tests that *do* touch storage pass a live pool ([`build_state`]); the
//!   convention is `TEST_DATABASE_URL` / `DATABASE_URL`, skipped when unset,
//!   matching `tests/audit_sink.rs`.
//! * JWTs are minted with [`AuthService::issue_token`] using the same secret the
//!   middleware verifies, so requests travel the real `require_auth` path.
//! * Requests go through [`tower::ServiceExt::oneshot`] — the whole stack runs,
//!   no TCP listener, no port races.
//!
//! Everything here is test scaffolding; unused helpers are expected in any one
//! test binary, hence the crate-level `dead_code` allowance.

#![allow(dead_code)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use platform_admin::{build_router, AdminState};
use platform_auth::{AuthService, IdentityGuard, NoopIdentity};
use platform_core::{
    AppConfig, Grant, GrantKind, GrantStore, GrantTable, HotReloadConfig, PolicyStore, Role,
};
use platform_datasource::{
    CompositeResolver, CredentialCipher, CredentialResolver, DataSourceRegistry, EncryptedResolver,
    EnvResolver, MasterKey,
};
use platform_gateway::{GatewayError, McpRouter, ToolBackend, ToolDescriptor};
use platform_mcp_server::McpCatalog;
use platform_storage::{
    AuditRepo, DataSourceRepo, ExternalTargetRepo, RoleGrantRepo, SettingsRepo, TenantRepo,
    ToolPolicyRepo, UserRepo,
};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

/// Tenant every harness-issued token belongs to (`docs/interfaces.md` §4).
pub const TEST_TENANT: &str = "default";

/// Shared secret for the harness `AuthService`. Never used outside tests.
pub const JWT_SECRET: &str = "c1-http-harness-secret";

/// Base64 of the 32 bytes `0x00..=0x1f` — a valid AES-256 master key, so the
/// harness needs no `PLATFORM_MASTER_KEY` environment variable.
const MASTER_KEY_B64: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

/// A `ToolBackend` exposing nothing — the SQL-precheck endpoint never dispatches
/// a tool, but `AdminState` still carries a router.
struct NoopBackend;

/// A tool backend that advertises the given descriptors (used by the §57.5.1
/// write-tool tests); calls are echoed without touching a database.
pub struct StubBackend {
    pub tools: Vec<ToolDescriptor>,
}

#[async_trait::async_trait]
impl ToolBackend for StubBackend {
    fn list_tools(&self, _ctx: &platform_core::TenantContext) -> Vec<ToolDescriptor> {
        self.tools.clone()
    }

    async fn call(
        &self,
        _ctx: &platform_core::TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, GatewayError> {
        Ok(serde_json::json!({ "called": tool_name, "args": args }))
    }
}

#[async_trait::async_trait]
impl ToolBackend for NoopBackend {
    fn list_tools(&self, _ctx: &platform_core::TenantContext) -> Vec<ToolDescriptor> {
        Vec::new()
    }

    async fn call(
        &self,
        _ctx: &platform_core::TenantContext,
        tool_name: &str,
        _args: Value,
    ) -> Result<Value, GatewayError> {
        Err(GatewayError::Platform(
            platform_core::PlatformError::ToolNotFound(tool_name.to_string()),
        ))
    }
}

/// A `PgPool` that never connects. Safe as long as the code under test rejects
/// the request before issuing a query.
pub fn lazy_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy("postgres://c1:c1@127.0.0.1:1/c1_noop")
        .expect("lazy pool should build without a server")
}

/// The live platform DB, if the test environment provides one.
///
/// Mirrors `tests/audit_sink.rs`: returns `None` unless `TEST_DATABASE_URL` is
/// set, so `cargo test` stays green without a database. Deliberately no
/// `DATABASE_URL` fallback — that would let a plain `cargo test` write into the
/// dev database.
pub async fn live_pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    platform_storage::migrator().run(&pool).await.ok()?;
    Some(pool)
}

/// A minimal [`AppConfig`] for the state, built from JSON so it stays decoupled
/// from whatever `config/default.yaml` happens to contain. The `database.url` is
/// a placeholder — nothing reads it on these code paths.
fn app_config() -> AppConfig {
    serde_json::from_value(serde_json::json!({
        "database": {
            "url": "postgres://harness-noop/c1",
            "max_connections": 2,
            "acquire_timeout_secs": 5
        }
    }))
    .expect("AppConfig should deserialize from JSON")
}

/// One assembled admin API: the state (for granting) plus the router (for
/// requests) and the auth service (for tokens).
pub struct Harness {
    pub state: AdminState,
    pub app: Router,
    pub auth: AuthService,
}

/// Build the admin API over `pool`. `grants` is shared with the state, the
/// catalog and the MCP router — the §11 single-source rule.
pub fn build_state(pool: PgPool, grants: GrantStore) -> Harness {
    build_state_with_identity(pool, grants, Arc::new(NoopIdentity))
}

/// Same, but with an explicit §23 identity resolver (production uses `DbIdentity`).
pub fn build_state_with_identity(
    pool: PgPool,
    grants: GrantStore,
    identity: Arc<dyn IdentityGuard>,
) -> Harness {
    build_state_inner(pool, grants, identity, None, None, None)
}

/// §57: the same harness with the AI session workspace switched on.
pub fn build_state_with_ai(pool: PgPool, grants: GrantStore, enabled: bool) -> Harness {
    build_state_inner(
        pool,
        grants,
        Arc::new(NoopIdentity),
        Some((enabled, false, false)),
        None,
        None,
    )
}

/// §57: harness with AI enabled and a scripted model backend attached.
pub fn build_state_with_ai_backend(
    pool: PgPool,
    grants: GrantStore,
    enabled: bool,
    allow_data_tools: bool,
    backend: Option<Arc<dyn platform_admin::ai::AiChatBackend>>,
) -> Harness {
    build_state_inner(
        pool,
        grants,
        Arc::new(NoopIdentity),
        Some((enabled, allow_data_tools, false)),
        backend,
        None,
    )
}

/// §57.5.1: full AI harness — switches, tool backend and model backend.
pub fn build_state_with_ai_full(
    pool: PgPool,
    grants: GrantStore,
    allow_data_tools: bool,
    allow_write_tools: bool,
    backend: Option<Arc<dyn platform_admin::ai::AiChatBackend>>,
    tool_backend: Option<Arc<dyn ToolBackend>>,
) -> Harness {
    build_state_inner(
        pool,
        grants,
        Arc::new(NoopIdentity),
        Some((true, allow_data_tools, allow_write_tools)),
        backend,
        tool_backend,
    )
}

fn build_state_inner(
    pool: PgPool,
    grants: GrantStore,
    identity: Arc<dyn IdentityGuard>,
    ai: Option<(bool, bool, bool)>,
    ai_backend: Option<Arc<dyn platform_admin::ai::AiChatBackend>>,
    tool_backend: Option<Arc<dyn ToolBackend>>,
) -> Harness {
    let auth = AuthService::new(JWT_SECRET, 3600);
    let registry = Arc::new(DataSourceRegistry::new());
    let cipher = Arc::new(CredentialCipher::new(
        MasterKey::from_base64(MASTER_KEY_B64).expect("valid master key"),
    ));
    let resolver: Arc<dyn CredentialResolver> = Arc::new(
        CompositeResolver::new(EnvResolver, None, None, false)
            .with_encrypted(EncryptedResolver::new((*cipher).clone())),
    );
    let tool_backend: Arc<dyn ToolBackend> = tool_backend.unwrap_or_else(|| Arc::new(NoopBackend));
    let mcp = Arc::new(McpRouter::with_backend(Vec::new(), tool_backend));
    let catalog = McpCatalog::new(registry.clone(), grants.clone()).with_docs(Arc::new(
        platform_storage::DatasourceDocRepo::new(pool.clone()),
    ));

    let mut state = AdminState::new(
        DataSourceRepo::new(pool.clone()),
        AuditRepo::new(pool.clone()),
        SettingsRepo::new(pool.clone()),
        ExternalTargetRepo::new(pool.clone()),
        UserRepo::new(pool.clone()),
        TenantRepo::new(pool.clone()),
        platform_storage::ApiKeyRepo::new(pool.clone()),
        auth.clone(),
        mcp,
        catalog,
        registry,
        resolver,
        cipher,
        HotReloadConfig::new(app_config()),
        ToolPolicyRepo::new(pool.clone()),
        PolicyStore::new(),
        RoleGrantRepo::new(pool.clone()),
        platform_storage::AdminChangeRepo::new(pool.clone()),
        platform_storage::QuotaRepo::new(pool.clone()),
        platform_storage::ColumnMaskRepo::new(pool.clone()),
        grants,
        TEST_TENANT,
        false,
        identity,
    )
    // §30: every harness gets the support-session repo so the header path is
    // exercised for real (the pool may be lazy on tests that never read).
    .with_support_sessions(platform_storage::SupportSessionRepo::new(pool.clone()));

    if let Some((enabled, allow_data_tools, allow_write_tools)) = ai {
        state = state
            .with_ai_sessions(
                platform_storage::AiSessionRepo::new(pool.clone()),
                enabled,
                allow_data_tools,
            )
            .with_ai_write_tools(allow_write_tools)
            .with_ai_backend(ai_backend);
    }

    let app = build_router(state.clone());
    Harness { state, app, auth }
}

/// Issue a token for a role in [`TEST_TENANT`], reaching every data source.
pub fn token(auth: &AuthService, role: Role) -> String {
    auth.issue_token("c1-user", TEST_TENANT, role, Vec::new())
        .expect("token should sign")
}

/// Configure an explicit `tool:call` **deny** for `role` (§11). Every role is
/// granted `tool:call` by the legacy matrix, so only an explicit deny can drive
/// the `403` branch.
pub fn deny_tool_call(grants: &GrantStore, role: Role) {
    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        role,
        Grant::new(GrantKind::Operation, "tool:call", false),
    );
    grants.replace(table);
}

/// GET `path` (optionally authenticated) and return the status plus the decoded
/// `{ code, data, message }` envelope.
pub async fn get_json(app: &Router, path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    send_json(app, Method::GET, path, bearer).await
}

/// DELETE `path` (optionally authenticated) and return the status plus the decoded
/// envelope. A `204 No Content` has no body, so the envelope decodes to
/// `Value::Null` — assert on the status alone there.
pub async fn delete_json(app: &Router, path: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    send_json(app, Method::DELETE, path, bearer).await
}

/// Shared request builder for the two helpers above (no request body).
async fn send_json(
    app: &Router,
    method: Method,
    path: &str,
    bearer: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = builder.body(Body::empty()).expect("request should build");

    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router should respond");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should collect");
    let envelope = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, envelope)
}

/// PUT `body` as JSON, optionally authenticated, and return the status plus the
/// decoded `{ code, data, message }` envelope. Mirrors [`post_json`].
pub async fn put_json(
    app: &Router,
    path: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    send_json_with_body(app, Method::PUT, path, bearer, body).await
}

/// POST `body` as JSON, optionally authenticated, and return the status plus the
/// decoded `{ code, data, message }` envelope.
pub async fn post_json(
    app: &Router,
    path: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    send_json_with_body(app, Method::POST, path, bearer, body).await
}

/// PATCH `body` as JSON, optionally authenticated, and return the status plus
/// the decoded `{ code, data, message }` envelope.
pub async fn patch_json(
    app: &Router,
    path: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    send_json_with_body(app, Method::PATCH, path, bearer, body).await
}

/// Shared builder for the body-carrying helpers (`POST` / `PUT` / `PATCH`).
async fn send_json_with_body(
    app: &Router,
    method: Method,
    path: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = builder
        .body(Body::from(body.to_string()))
        .expect("request should build");

    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router should respond");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should collect");
    let envelope = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, envelope)
}
