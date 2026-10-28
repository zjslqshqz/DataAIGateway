//! Gateway middleware: authentication, rate limiting and audit (BE-06, BE-13).

pub mod api_key;
pub mod audit;
pub mod auth;
pub mod composite_auth;
pub mod governance;
pub mod oauth2;
pub mod rate_limit;
pub mod sdk_auth;

pub use api_key::{ApiKeyAuth, ApiKeyPrincipal, ApiKeyVerifier, StorageApiKeyVerifier};
pub use audit::{status, AuditRecord, AuditSink, NoopAuditSink};
pub use auth::{extract_bearer, JwtAuth};
pub use composite_auth::{ApiKeyProvider, AuthHeaders, AuthMethod, CompositeAuth, JwtProvider};
pub use governance::ToolGovernor;
pub use oauth2::{HttpJwksSource, JwksSource, OAuth2Auth};
pub use rate_limit::RateLimiter;
pub use sdk_auth::{CompositeSdkAuthProvider, JwtSdkAuthProvider, TenantParts};
