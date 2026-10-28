//! Shared Axum state for the admin API plus the JWT authentication middleware.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use platform_auth::AuthService;
use platform_core::{
    GrantStore, HotReloadConfig, Permission, PlatformError, PolicyStore, TenantContext,
};
use platform_datasource::{CredentialCipher, CredentialResolver, DataSourceRegistry};
use platform_gateway::McpRouter;
use platform_mcp_server::McpCatalog;
use platform_storage::{
    ApiKeyRepo, AuditRepo, DataSourceRepo, ExternalTargetRepo, RoleGrantRepo, SettingsRepo,
    TenantRepo, ToolPolicyRepo, UserRepo,
};

use crate::response::ApiError;

/// Everything the admin handlers need. Repositories are cheap `Clone` handles
/// over a shared `sqlx::PgPool`, so cloning the state per request is fine.
#[derive(Clone)]
pub struct AdminState {
    pub datasources: DataSourceRepo,
    pub audit: AuditRepo,
    pub settings: SettingsRepo,
    pub external: ExternalTargetRepo,
    pub users: UserRepo,
    /// Platform-level tenant CRUD (`docs/interfaces.md` §5.4).
    pub tenants: TenantRepo,
    /// Agent API keys (`docs/interfaces.md` §18.2).
    pub api_keys: ApiKeyRepo,
    pub auth: AuthService,
    /// Tool listing / dispatch for `/api/v1/mcp/tools*` (BE-07).
    pub mcp: Arc<McpRouter>,
    /// Resource / prompt content for `/api/v1/mcp/resources*` and
    /// `/api/v1/mcp/prompts*` (interfaces v2 §12 / §12.1). Built in
    /// `platform-mcp-server`; this API mirrors it over REST for the console.
    pub catalog: McpCatalog,
    /// Live connection pools (BE-02), for health probes and connection tests.
    pub registry: Arc<DataSourceRegistry>,
    /// Resolves data-source credentials when opening a pool.
    pub resolver: Arc<dyn CredentialResolver>,
    /// Encrypts inbound passwords before persistence (v2 §9.2).
    pub cipher: Arc<CredentialCipher>,
    pub hot: HotReloadConfig,
    /// Persisted per-tool policies (interfaces v2 §10).
    pub tool_policies: ToolPolicyRepo,
    /// The live policy snapshot the router and this API both read, so a `PUT`
    /// takes effect on the very next tool call.
    pub policies: PolicyStore,
    /// Persisted role grants (interfaces v2 §11).
    pub role_grants: RoleGrantRepo,
    /// **The** authorization rule (§11) — shared with `platform-gateway`.
    pub grants: GrantStore,
    /// Tenant the login endpoint resolves usernames against when the request
    /// does not name one (`docs/interfaces.md` §4).
    pub default_tenant: String,
    /// Whether `inline` (plaintext) credentials are accepted (local test only).
    pub allow_inline_credentials: bool,
}

impl AdminState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        datasources: DataSourceRepo,
        audit: AuditRepo,
        settings: SettingsRepo,
        external: ExternalTargetRepo,
        users: UserRepo,
        tenants: TenantRepo,
        api_keys: ApiKeyRepo,
        auth: AuthService,
        mcp: Arc<McpRouter>,
        catalog: McpCatalog,
        registry: Arc<DataSourceRegistry>,
        resolver: Arc<dyn CredentialResolver>,
        cipher: Arc<CredentialCipher>,
        hot: HotReloadConfig,
        tool_policies: ToolPolicyRepo,
        policies: PolicyStore,
        role_grants: RoleGrantRepo,
        grants: GrantStore,
        default_tenant: impl Into<String>,
        allow_inline_credentials: bool,
    ) -> Self {
        Self {
            datasources,
            audit,
            settings,
            external,
            users,
            tenants,
            api_keys,
            auth,
            mcp,
            catalog,
            registry,
            resolver,
            cipher,
            hot,
            tool_policies,
            policies,
            role_grants,
            grants,
            default_tenant: default_tenant.into(),
            allow_inline_credentials,
        }
    }

    /// Enforce a permission through the shared grant store (§11).
    ///
    /// Handlers must call this instead of reading `Role::can_*` directly, so the
    /// gateway and the admin API can never disagree about who may do what.
    pub fn authorize(
        &self,
        ctx: &TenantContext,
        permission: Permission,
    ) -> Result<(), PlatformError> {
        if self.grants.authorize_operation(ctx, permission) {
            Ok(())
        } else {
            Err(PlatformError::Forbidden)
        }
    }
}

/// Reject a request whose `Authorization: Bearer <jwt>` is missing or invalid,
/// otherwise inject the derived `TenantContext` into request extensions where
/// handlers read it with `Extension<TenantContext>`.
pub async fn require_auth(
    State(state): State<AdminState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(PlatformError::Unauthorized)?;

    let claims = state.auth.verify_jwt(token)?;
    req.extensions_mut().insert(claims.to_tenant_context());
    Ok(next.run(req).await)
}
