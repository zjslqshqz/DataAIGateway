//! Shared Axum state for the admin API plus the JWT authentication middleware.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use platform_auth::{AuthService, IdentityGuard};
use platform_core::{
    GrantKind, GrantStore, HotReloadConfig, Permission, PlatformError, PolicyStore, Role,
    TenantContext,
};
use platform_datasource::{CredentialCipher, CredentialResolver, DataSourceRegistry};
use platform_gateway::{FederationBackend, McpRouter};
use platform_mcp_server::McpCatalog;
use platform_storage::{
    AdminChangeRepo, AiSessionRepo, ApiKeyRepo, AuditRepo, ColumnMaskRepo, DataSourceRepo,
    ExternalTargetRepo, QuotaRepo, RoleGrantRepo, SettingsRepo, SupportSessionRepo, TenantRepo,
    ToolPolicyRepo, UserRepo,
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
    /// Append-only log of permission-changing admin writes (A1, §22).
    pub admin_changes: AdminChangeRepo,
    /// Daily tool-call counters, read by the usage view (E3, §24).
    pub quota: QuotaRepo,
    /// Per-column masking policies (B4, §25).
    pub column_masks: ColumnMaskRepo,
    /// **The** authorization rule (§11) — shared with `platform-gateway`.
    pub grants: GrantStore,
    /// Tenant the login endpoint resolves usernames against when the request
    /// does not name one (`docs/interfaces.md` §4).
    pub default_tenant: String,
    /// Whether `inline` (plaintext) credentials are accepted (local test only).
    pub allow_inline_credentials: bool,
    /// §23: resolves the live account state behind a verified token.
    /// Production wires `DbIdentity`; tests without a database use `NoopIdentity`.
    pub identity: Arc<dyn IdentityGuard>,
    /// §30: time-boxed read-only cross-tenant support windows. Optional so
    /// existing constructors keep working; without it the `X-Support-Session`
    /// header is simply rejected.
    pub support_sessions: Option<SupportSessionRepo>,
    /// External MCP federation backend, when the binary wired one
    /// (`docs/interfaces.md` §18.3). Optional so existing constructors keep
    /// working; without it the external-target write paths simply skip the
    /// post-write refresh.
    pub federation: Option<Arc<FederationBackend>>,
    /// §57: AI session workspace. Optional so constructors keep their
    /// signature; handlers answer 404 until [`Self::with_ai_sessions`] turns it
    /// on (the contract default).
    pub ai_sessions: Option<AiSessionRepo>,
    pub ai_session_enabled: bool,
    pub ai_allow_data_tools: bool,
    /// §57.5.1: deployment gate for `execute_statement` in AI sessions.
    pub ai_allow_write_tools: bool,
    /// §57: model client. `None` = unconfigured; the message endpoint answers
    /// `409 ai_not_configured`.
    pub ai_backend: Option<Arc<dyn crate::ai::AiChatBackend>>,
}

impl AdminState {
    /// Tag registry over the same pool as the data-source repo (§36).
    pub fn tags(&self) -> platform_storage::TagRepo {
        platform_storage::TagRepo::new(self.datasources.pool().clone())
    }

    /// Mask-policy sets over the same pool (§37).
    pub fn mask_policies(&self) -> platform_storage::MaskPolicyRepo {
        platform_storage::MaskPolicyRepo::new(self.datasources.pool().clone())
    }

    /// Versioned data-source documentation over the same pool (§54).
    pub fn datasource_docs(&self) -> platform_storage::DatasourceDocRepo {
        platform_storage::DatasourceDocRepo::new(self.datasources.pool().clone())
    }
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
        admin_changes: AdminChangeRepo,
        quota: QuotaRepo,
        column_masks: ColumnMaskRepo,
        grants: GrantStore,
        default_tenant: impl Into<String>,
        allow_inline_credentials: bool,
        identity: Arc<dyn IdentityGuard>,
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
            admin_changes,
            quota,
            column_masks,
            grants,
            default_tenant: default_tenant.into(),
            allow_inline_credentials,
            identity,
            support_sessions: None,
            federation: None,
            ai_sessions: None,
            ai_session_enabled: false,
            ai_allow_data_tools: false,
            ai_allow_write_tools: false,
            ai_backend: None,
        }
    }

    /// §57.5.1: allow `execute_statement` to enter the AI tool set (still
    /// requires the per-message `approve_write_tools` and §20 gates).
    pub fn with_ai_write_tools(mut self, allowed: bool) -> Self {
        self.ai_allow_write_tools = allowed;
        self
    }

    /// Attach the §57 model client (production: `AiClient::from_env`). Without
    /// it the message endpoint answers `409 ai_not_configured`.
    pub fn with_ai_backend(mut self, backend: Option<Arc<dyn crate::ai::AiChatBackend>>) -> Self {
        self.ai_backend = backend;
        self
    }

    /// Attach the §57 AI workspace. `session_enabled = false` keeps every
    /// `/api/v1/ai/*` route at 404 (contract default).
    pub fn with_ai_sessions(
        mut self,
        repo: AiSessionRepo,
        session_enabled: bool,
        allow_data_tools: bool,
    ) -> Self {
        self.ai_sessions = Some(repo);
        self.ai_session_enabled = session_enabled;
        self.ai_allow_data_tools = allow_data_tools;
        self
    }

    /// The AI repo when the feature is enabled, else `None` (handlers → 404).
    pub fn ai(&self) -> Option<&AiSessionRepo> {
        if self.ai_session_enabled {
            self.ai_sessions.as_ref()
        } else {
            None
        }
    }

    /// Attach the §30 support-session repo. Additive, like [`Self::with_federation`],
    /// so `AdminState::new` keeps its signature.
    pub fn with_support_sessions(mut self, repo: SupportSessionRepo) -> Self {
        self.support_sessions = Some(repo);
        self
    }

    /// Attach the federation backend assembled by `platform-server`, so
    /// `POST` / `DELETE /api/v1/mcp/external` refresh the advertised tool list
    /// before responding (§18.3).
    ///
    /// Additive on purpose: `AdminState::new` keeps its signature, so callers
    /// that have no federation (tests, embedded use) are unaffected.
    pub fn with_federation(mut self, federation: Arc<FederationBackend>) -> Self {
        self.federation = Some(federation);
        self
    }

    /// Best-effort refresh after a successful external-target write (§18.3).
    ///
    /// The row is already committed when this runs, so a refresh failure is
    /// logged and swallowed — it must never turn a 200/201 into a 5xx. The 30s
    /// reconcile loop picks the change up regardless.
    pub async fn refresh_federation(&self) {
        let Some(federation) = self.federation.as_ref() else {
            return;
        };
        if let Err(e) = federation.refresh().await {
            tracing::warn!(error = %e, "federation refresh after external-target write failed");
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

    /// Enforce a datasource-level grant (explicit allow/deny) in addition to the
    /// operation permission — used by endpoints that expose one source's data.
    pub fn authorize_datasource(
        &self,
        ctx: &TenantContext,
        datasource_id: &str,
    ) -> Result<(), PlatformError> {
        if self
            .grants
            .authorize(ctx, GrantKind::Datasource, datasource_id)
        {
            Ok(())
        } else {
            Err(PlatformError::Forbidden)
        }
    }
}

/// Header carrying the §30 support-session id (`X-Support-Session`).
pub const SUPPORT_SESSION_HEADER: &str = "x-support-session";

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
    // §23: the live account wins over the claims (role / deletion / revocation).
    let context = state.identity.resolve(&claims).await?;

    // §30: a support session swaps the tenant — never the user — and is
    // read-only. Everything below happens in this one place, so no handler needs
    // a "target tenant" parameter (the shape §29 rejected).
    let support_id = req
        .headers()
        .get(SUPPORT_SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let context = match support_id {
        Some(id) => {
            let Some(repo) = state.support_sessions.as_ref() else {
                return Err(PlatformError::Forbidden.into());
            };
            let actor = context.user_id.as_deref().ok_or(PlatformError::Forbidden)?;
            // Unknown / expired / revoked / somebody else's session all land
            // here: one 403, no existence probe (§30.3).
            let session = repo
                .resolve_active(id, actor, &context.tenant_id)
                .await?
                .ok_or(PlatformError::Forbidden)?;

            if req.method() != Method::GET {
                return Err(ApiError {
                    status: 403,
                    code: 403,
                    message: "support access is read-only".to_string(),
                    ..ApiError::default()
                });
            }

            tracing::info!(
                support_session = %session.id,
                target_tenant = %session.target_tenant,
                method = %req.method(),
                path = %req.uri().path(),
                "support access"
            );

            // Read-only principal: the operator's own identity stays the audit
            // subject, but inside the window they act as a viewer of the target.
            TenantContext {
                tenant_id: session.target_tenant.clone(),
                role: Role::Viewer,
                ..context
            }
        }
        None => context,
    };

    req.extensions_mut().insert(context);
    Ok(next.run(req).await)
}
