//! Shared Axum state for the admin API plus the JWT authentication middleware.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use platform_auth::AuthService;
use platform_core::{HotReloadConfig, PlatformError, PolicyStore};
use platform_datasource::{CredentialCipher, CredentialResolver, DataSourceRegistry};
use platform_gateway::McpRouter;
use platform_storage::{
    AuditRepo, DataSourceRepo, ExternalTargetRepo, SettingsRepo, ToolPolicyRepo, UserRepo,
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
    pub auth: AuthService,
    /// Tool listing / dispatch for `/api/v1/mcp/tools*` (BE-07).
    pub mcp: Arc<McpRouter>,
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
    /// Tenant the login endpoint resolves usernames against when the request
    /// does not name one (`docs/interfaces.md` §4).
    pub default_tenant: String,
}

impl AdminState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        datasources: DataSourceRepo,
        audit: AuditRepo,
        settings: SettingsRepo,
        external: ExternalTargetRepo,
        users: UserRepo,
        auth: AuthService,
        mcp: Arc<McpRouter>,
        registry: Arc<DataSourceRegistry>,
        resolver: Arc<dyn CredentialResolver>,
        cipher: Arc<CredentialCipher>,
        hot: HotReloadConfig,
        tool_policies: ToolPolicyRepo,
        policies: PolicyStore,
        default_tenant: impl Into<String>,
    ) -> Self {
        Self {
            datasources,
            audit,
            settings,
            external,
            users,
            auth,
            mcp,
            registry,
            resolver,
            cipher,
            hot,
            tool_policies,
            policies,
            default_tenant: default_tenant.into(),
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
