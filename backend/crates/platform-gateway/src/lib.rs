//! platform-gateway — MCP transport, auth/rate-limit/audit middleware, routing and
//! federation (BE-05, BE-06, BE-07, BE-13, BE-16).
//!
//! - [`error::GatewayError`] — gateway-specific error surface.
//! - [`rmcp_server`] / [`rmcp_http`] — the rmcp Streamable-HTTP server, covering
//!   every protocol version in `interfaces.md §6.1`, plus the platform's
//!   authentication and per-session tenant pinning layers.
//! - [`router`] — `<target>_<tool>` name resolution, tenant authorization and the
//!   [`router::ToolBackend`] seam (BE-07); [`datasource_backend::DatasourceToolBackend`]
//!   wires it to `platform-mcp-server`.
//! - [`middleware`] — JWT / API-Key / composite auth, per-data-source rate limiting
//!   and audit records (BE-06, BE-13); [`middleware::mcp_auth::CompositeMcpAuth`]
//!   maps MCP bearer tokens to a tenant context.
//!
//! External MCP federation (BE-16, `docs/interfaces.md` §18.3) is the second
//! [`router::ToolBackend`]: `platform-server` attaches a
//! [`federation::FederationBackend`] next to the data-source backend, so
//! registered external targets appear in `tools/list` under a `<target>_` prefix.

pub mod datasource_backend;
pub mod error;
pub mod federation;
pub mod identity;
pub mod masking;
pub mod middleware;
pub mod rmcp_http;
pub mod rmcp_server;
pub mod router;

pub use datasource_backend::DatasourceToolBackend;
pub use error::GatewayError;
pub use federation::{
    valid_target_name, FederationBackend, RefreshOutcome, CONNECT_TIMEOUT, REFRESH_INTERVAL,
    REFRESH_METRIC,
};
pub use identity::DbIdentity;
pub use masking::{apply_masks, DbMaskProvider, MaskProvider};
pub use middleware::{
    status, ApiKeyAuth, ApiKeyPrincipal, ApiKeyProvider, ApiKeyVerifier, AuditRecord, AuditSink,
    AuthHeaders, AuthMethod, CompositeAuth, CompositeMcpAuth, HttpJwksSource, JwksSource, JwtAuth,
    JwtMcpAuth, JwtProvider, NoopAuditSink, OAuth2Auth, RateLimiter, StorageApiKeyVerifier,
    ToolGovernor,
};
pub use router::{
    qualify_tool_name, resolve_tool_name, GatewayStatusProvider, McpRouter, QualifiedTool,
    ToolBackend, ToolDescriptor,
};
