//! JWT issuing and verification (BE-08).
//!
//! Tokens are HS256-signed with the platform secret. The payload carries the
//! tenant, role and per-data-source allow-list so the gateway can build a
//! [`TenantContext`] without a database round-trip on every request.

use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::{
    decode, encode, get_current_timestamp, Algorithm, DecodingKey, EncodingKey, Header, Validation,
};
use serde::{Deserialize, Serialize};

use platform_core::{AppConfig, AuthConfig, PlatformError, Role, TenantContext};

/// Signed JWT payload. Field names follow the spec (§BE-08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// Subject — the user id.
    pub sub: String,
    pub tenant_id: String,
    pub role: Role,
    /// Data sources this principal may reach. Empty means "all in tenant".
    #[serde(default)]
    pub datasource_ids: Vec<String>,
    /// Token generation (§23). Missing on pre-A3 tokens ⇒ `0`.
    #[serde(default, rename = "ver")]
    pub token_version: u32,
    /// Expiry (unix seconds).
    pub exp: u64,
    /// Issued-at (unix seconds).
    pub iat: u64,
}

impl Claims {
    /// Project the claims onto the mechanism-independent caller context injected
    /// downstream by the auth middleware chain.
    pub fn to_tenant_context(&self) -> TenantContext {
        TenantContext {
            tenant_id: self.tenant_id.clone(),
            user_id: Some(self.sub.clone()),
            role: self.role,
            datasource_ids: self.datasource_ids.clone(),
        }
    }
}

/// Issues and verifies HS256 JWTs. Cheap to clone; share it via Axum state.
#[derive(Clone)]
pub struct AuthService {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    ttl_secs: u64,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never expose key material through `Debug`.
        f.debug_struct("AuthService")
            .field("ttl_secs", &self.ttl_secs)
            .finish_non_exhaustive()
    }
}

impl AuthService {
    /// Build a service from a raw secret and a token lifetime (seconds).
    pub fn new(secret: impl AsRef<[u8]>, ttl_secs: u64) -> Self {
        let secret = secret.as_ref();
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_required_spec_claims(&["exp", "sub"]);
        Self {
            encoding: EncodingKey::from_secret(secret),
            decoding: DecodingKey::from_secret(secret),
            validation,
            ttl_secs,
        }
    }

    /// Build a service from the shared [`AppConfig`] auth section.
    pub fn from_config(cfg: &AppConfig) -> Result<Self, PlatformError> {
        Self::from_auth_config(&cfg.auth)
    }

    /// Build a service from an [`AuthConfig`].
    pub fn from_auth_config(cfg: &AuthConfig) -> Result<Self, PlatformError> {
        if cfg.jwt_secret.trim().is_empty() {
            return Err(PlatformError::Config(
                "auth.jwt_secret must not be empty".into(),
            ));
        }
        Ok(Self::new(cfg.jwt_secret.as_bytes(), cfg.jwt_ttl_secs))
    }

    /// Configured token lifetime in seconds.
    pub fn ttl_secs(&self) -> u64 {
        self.ttl_secs
    }

    /// Mint a token for a principal.
    pub fn issue_token(
        &self,
        sub: impl Into<String>,
        tenant_id: impl Into<String>,
        role: Role,
        datasource_ids: Vec<String>,
    ) -> Result<String, PlatformError> {
        self.issue_token_with_version(sub, tenant_id, role, datasource_ids, 0)
    }

    /// Mint a token carrying the user's current token generation (§23). The
    /// login path uses this so that a later `bump_token_version` invalidates it.
    pub fn issue_token_with_version(
        &self,
        sub: impl Into<String>,
        tenant_id: impl Into<String>,
        role: Role,
        datasource_ids: Vec<String>,
        token_version: u32,
    ) -> Result<String, PlatformError> {
        let now = get_current_timestamp();
        let claims = Claims {
            sub: sub.into(),
            tenant_id: tenant_id.into(),
            role,
            datasource_ids,
            token_version,
            exp: now + self.ttl_secs,
            iat: now,
        };
        self.encode_claims(&claims)
    }

    /// Sign arbitrary claims. Kept private so callers go through `issue_token`,
    /// but reachable from the unit tests in this module.
    fn encode_claims(&self, claims: &Claims) -> Result<String, PlatformError> {
        encode(&Header::new(Algorithm::HS256), claims, &self.encoding)
            .map_err(|e| PlatformError::Internal(format!("failed to sign token: {e}")))
    }

    /// Verify a token and return its claims. Any failure — malformed, bad
    /// signature, wrong algorithm or expired — maps to [`PlatformError::Unauthorized`].
    pub fn verify_jwt(&self, token: &str) -> Result<Claims, PlatformError> {
        let data = decode::<Claims>(token, &self.decoding, &self.validation)
            .map_err(|e| map_jwt_error(e.kind()))?;
        Ok(data.claims)
    }
}

/// Collapse every JWT failure mode onto `Unauthorized`; callers must not reveal
/// *why* a token was rejected to the client.
fn map_jwt_error(kind: &ErrorKind) -> PlatformError {
    match kind {
        ErrorKind::ExpiredSignature
        | ErrorKind::ImmatureSignature
        | ErrorKind::InvalidToken
        | ErrorKind::InvalidSignature
        | ErrorKind::InvalidAlgorithm
        | ErrorKind::MissingRequiredClaim(_)
        | ErrorKind::InvalidClaimFormat(_) => PlatformError::Unauthorized,
        _ => PlatformError::Unauthorized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> AuthService {
        AuthService::new("unit-test-secret", 3600)
    }

    #[test]
    fn issue_and_verify_roundtrip() {
        let svc = service();
        let token = svc
            .issue_token("u1", "t1", Role::Operator, vec!["ds-a".into()])
            .unwrap();
        let claims = svc.verify_jwt(&token).unwrap();
        assert_eq!(claims.sub, "u1");
        assert_eq!(claims.tenant_id, "t1");
        assert_eq!(claims.role, Role::Operator);
        assert_eq!(claims.datasource_ids, vec!["ds-a".to_string()]);
        assert!(claims.exp > claims.iat);

        let ctx = claims.to_tenant_context();
        assert_eq!(ctx.user_id.as_deref(), Some("u1"));
        assert!(ctx.allows_datasource("ds-a"));
        assert!(!ctx.allows_datasource("ds-b"));
    }

    #[test]
    fn wrong_secret_is_unauthorized() {
        let token = service()
            .issue_token("u1", "t1", Role::Viewer, vec![])
            .unwrap();
        let other = AuthService::new("a-different-secret", 3600);
        assert!(matches!(
            other.verify_jwt(&token),
            Err(PlatformError::Unauthorized)
        ));
    }

    #[test]
    fn malformed_token_is_unauthorized() {
        assert!(matches!(
            service().verify_jwt("not-a-jwt"),
            Err(PlatformError::Unauthorized)
        ));
    }

    #[test]
    fn expired_token_is_rejected() {
        // Build a token whose `exp` is well past the validator's leeway.
        let svc = service();
        let now = get_current_timestamp();
        let expired = Claims {
            sub: "u1".into(),
            tenant_id: "t1".into(),
            role: Role::Admin,
            datasource_ids: vec![],
            token_version: 0,
            iat: now - 7200,
            exp: now - 3600,
        };
        let token = svc.encode_claims(&expired).unwrap();
        assert!(matches!(
            svc.verify_jwt(&token),
            Err(PlatformError::Unauthorized)
        ));
    }

    #[test]
    fn empty_secret_is_rejected() {
        let cfg = AuthConfig {
            jwt_secret: "  ".into(),
            ..Default::default()
        };
        assert!(AuthService::from_auth_config(&cfg).is_err());
    }
}
