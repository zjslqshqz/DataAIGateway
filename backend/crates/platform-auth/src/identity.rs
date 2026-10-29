//! Live identity resolution (§23).
//!
//! A verified JWT only proves the token was signed by us and has not expired.
//! A3 requires the *current* account state to win: roles change, users get
//! deleted, and tokens get revoked long before their `exp`. Implementations of
//! [`IdentityGuard`] re-resolve the principal on every request; [`NoopIdentity`]
//! keeps the old claim-only behaviour for unit tests that have no database.

use async_trait::async_trait;
use platform_core::{PlatformError, TenantContext};

use crate::jwt::Claims;

/// Re-resolves the live principal behind a verified token.
#[async_trait]
pub trait IdentityGuard: Send + Sync {
    /// `Ok` carries the authoritative context; any failure maps to `401` upstream.
    async fn resolve(&self, claims: &Claims) -> Result<TenantContext, PlatformError>;
}

/// Claim-only resolution. Test / no-database scaffolding:
/// **never wire this in `platform-server`** (§23.4).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopIdentity;

#[async_trait]
impl IdentityGuard for NoopIdentity {
    async fn resolve(&self, claims: &Claims) -> Result<TenantContext, PlatformError> {
        Ok(claims.to_tenant_context())
    }
}
