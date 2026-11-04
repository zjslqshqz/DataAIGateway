//! platform-gateway — MCP transport, auth/rate-limit/audit middleware, routing and
//! federation (BE-05, BE-06, BE-07, BE-13, BE-16).
//!
//! - [`error::GatewayError`] — gateway-specific error surface.
//! - [`transport`] — stdio / Streamable-HTTP MCP servers (BE-05) and server details.
//! - [`handler::GatewayServerHandler`] — MCP `tools/list` + `tools/call` over the router.
//! - [`router`] — `<target>_<tool>` name resolution, tenant authorization and the
//!   [`router::ToolBackend`] seam (BE-07); [`datasource_backend::DatasourceToolBackend`]
//!   wires it to `platform-mcp-server`.
//! - [`middleware`] — JWT / API-Key / composite auth, per-data-source rate limiting
//!   and audit records (BE-06, BE-13), incl. the SDK auth bridge
//!   [`middleware::sdk_auth::JwtSdkAuthProvider`].
//!
//! External MCP federation (BE-16, `docs/interfaces.md` §18.3) is the second
//! [`router::ToolBackend`]: `platform-server` attaches a
//! [`federation::FederationBackend`] next to the data-source backend, so
//! registered external targets appear in `tools/list` under a `<target>_` prefix.

pub mod datasource_backend;
pub mod error;
pub mod federation;
pub mod handler;
pub mod identity;
pub mod masking;
pub mod middleware;
pub mod rmcp_http;
pub mod rmcp_server;
pub mod router;
pub mod transport;

pub use datasource_backend::DatasourceToolBackend;
pub use error::GatewayError;
pub use federation::{
    valid_target_name, FederationBackend, RefreshOutcome, CONNECT_TIMEOUT, REFRESH_INTERVAL,
    REFRESH_METRIC,
};
pub use handler::GatewayServerHandler;
pub use identity::DbIdentity;
pub use masking::{apply_masks, DbMaskProvider, MaskProvider};
pub use middleware::{
    status, ApiKeyAuth, ApiKeyPrincipal, ApiKeyProvider, ApiKeyVerifier, AuditRecord, AuditSink,
    AuthHeaders, AuthMethod, CompositeAuth, CompositeSdkAuthProvider, HttpJwksSource, JwksSource,
    JwtAuth, JwtProvider, JwtSdkAuthProvider, NoopAuditSink, OAuth2Auth, RateLimiter,
    StorageApiKeyVerifier, TenantParts, ToolGovernor,
};
// The MCP HTTP transport's bearer-token hook, re-exported under a distinct name
// so it can't be confused with the platform's own `AuthMethod` chain link.
pub use router::{
    qualify_tool_name, resolve_tool_name, McpRouter, QualifiedTool, ToolBackend, ToolDescriptor,
};
pub use rust_mcp_sdk::auth::AuthProvider as SdkAuthProvider;
pub use transport::http::{serve_http, HttpServeOptions};
pub use transport::stdio::serve_stdio;
pub use transport::{server_details, TransportType};
