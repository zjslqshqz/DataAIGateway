//! OAuth2 / OIDC bearer-token verification against a JWKS (BE-13).
//!
//! Verifies an OIDC access token by looking up its signing key (`kid`) in the
//! issuer's JWKS and validating the signature plus `iss` / `aud`. The JWKS is
//! fetched over HTTP and cached with a TTL. Produces the same
//! [`TenantContext`] as the JWT and API-Key links so it drops into the
//! [`crate::middleware::composite_auth::CompositeAuth`] chain.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use jsonwebtoken::jwk::{Jwk, JwkSet, KeyAlgorithm};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde_json::Value;
use tokio::sync::RwLock;

use platform_core::{OAuth2Config, PlatformError, Role, TenantContext};

use crate::error::GatewayError;
use crate::middleware::auth::extract_bearer;
use crate::middleware::composite_auth::{AuthHeaders, AuthMethod};

/// Supplies a JWKS document. Abstracted so the verifier is testable without a
/// live issuer.
#[async_trait]
pub trait JwksSource: Send + Sync {
    async fn jwks(&self) -> Result<JwkSet, PlatformError>;
}

struct CachedJwks {
    fetched: Instant,
    set: JwkSet,
}

/// HTTP JWKS source with a TTL cache.
pub struct HttpJwksSource {
    url: String,
    client: reqwest::Client,
    ttl: Duration,
    cache: RwLock<Option<CachedJwks>>,
}

impl HttpJwksSource {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            client: reqwest::Client::new(),
            ttl: Duration::from_secs(3600),
            cache: RwLock::new(None),
        }
    }

    /// Override the cache TTL (default 1 hour).
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The JWKS URL being used.
    pub fn url(&self) -> &str {
        &self.url
    }
}

#[async_trait]
impl JwksSource for HttpJwksSource {
    async fn jwks(&self) -> Result<JwkSet, PlatformError> {
        if let Some(cached) = self.cache.read().await.as_ref() {
            if cached.fetched.elapsed() < self.ttl {
                return Ok(cached.set.clone());
            }
        }
        let response = self
            .client
            .get(&self.url)
            .send()
            .await
            .map_err(|e| PlatformError::Internal(format!("JWKS fetch failed: {e}")))?
            .error_for_status()
            .map_err(|e| PlatformError::Internal(format!("JWKS endpoint error: {e}")))?;
        let set: JwkSet = response
            .json()
            .await
            .map_err(|e| PlatformError::Internal(format!("JWKS parse failed: {e}")))?;
        *self.cache.write().await = Some(CachedJwks {
            fetched: Instant::now(),
            set: set.clone(),
        });
        Ok(set)
    }
}

/// OAuth2/OIDC bearer verifier.
pub struct OAuth2Auth {
    source: Arc<dyn JwksSource>,
    issuer: Option<String>,
    audience: Option<String>,
}

impl OAuth2Auth {
    pub fn new(
        source: Arc<dyn JwksSource>,
        issuer: Option<String>,
        audience: Option<String>,
    ) -> Self {
        Self {
            source,
            issuer,
            audience,
        }
    }

    /// Build from config, deriving the JWKS URL from the issuer
    /// (`<issuer>/.well-known/jwks.json`).
    pub fn from_config(cfg: &OAuth2Config) -> Self {
        let base = cfg.issuer.trim_end_matches('/');
        let jwks_url = format!("{base}/.well-known/jwks.json");
        let audience = if cfg.audience.trim().is_empty() {
            None
        } else {
            Some(cfg.audience.clone())
        };
        Self::new(
            Arc::new(HttpJwksSource::new(jwks_url)),
            Some(cfg.issuer.clone()),
            audience,
        )
    }

    /// Verify a bearer token. Any failure (bad signature, wrong `iss`/`aud`,
    /// unknown `kid`, expired) maps to [`GatewayError::Unauthorized`].
    pub async fn verify(&self, token: &str) -> Result<TenantContext, GatewayError> {
        let header = decode_header(token).map_err(|_| GatewayError::Unauthorized)?;
        let set = self.source.jwks().await.map_err(GatewayError::Platform)?;
        let jwk = match &header.kid {
            Some(kid) => set.find(kid),
            None => set.keys.first(),
        }
        .ok_or(GatewayError::Unauthorized)?;

        let algorithm = algorithm_of(jwk).ok_or(GatewayError::Unauthorized)?;
        let mut validation = Validation::new(algorithm);
        if let Some(issuer) = &self.issuer {
            validation.set_issuer(std::slice::from_ref(issuer));
        }
        match &self.audience {
            Some(audience) => validation.set_audience(std::slice::from_ref(audience)),
            None => validation.validate_aud = false,
        }

        let key = DecodingKey::from_jwk(jwk).map_err(|_| GatewayError::Unauthorized)?;
        let data =
            decode::<Value>(token, &key, &validation).map_err(|_| GatewayError::Unauthorized)?;
        Ok(claims_to_context(&data.claims, self.issuer.as_deref()))
    }
}

#[async_trait]
impl AuthMethod for OAuth2Auth {
    fn name(&self) -> &'static str {
        "oauth2"
    }

    async fn authenticate(
        &self,
        headers: &AuthHeaders,
    ) -> Result<Option<TenantContext>, GatewayError> {
        let Some(header) = headers.authorization.as_deref() else {
            return Ok(None);
        };
        // Not a bearer header at all → let the next method try.
        let Ok(token) = extract_bearer(header) else {
            return Ok(None);
        };
        match self.verify(token).await {
            Ok(ctx) => Ok(Some(ctx)),
            Err(GatewayError::Unauthorized) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Map a JWK's declared algorithm onto a `jsonwebtoken` algorithm.
fn algorithm_of(jwk: &Jwk) -> Option<Algorithm> {
    let algorithm = match jwk.common.key_algorithm? {
        KeyAlgorithm::HS256 => Algorithm::HS256,
        KeyAlgorithm::HS384 => Algorithm::HS384,
        KeyAlgorithm::HS512 => Algorithm::HS512,
        KeyAlgorithm::RS256 => Algorithm::RS256,
        KeyAlgorithm::RS384 => Algorithm::RS384,
        KeyAlgorithm::RS512 => Algorithm::RS512,
        KeyAlgorithm::PS256 => Algorithm::PS256,
        KeyAlgorithm::PS384 => Algorithm::PS384,
        KeyAlgorithm::PS512 => Algorithm::PS512,
        KeyAlgorithm::ES256 => Algorithm::ES256,
        KeyAlgorithm::ES384 => Algorithm::ES384,
        KeyAlgorithm::EdDSA => Algorithm::EdDSA,
        _ => return None,
    };
    Some(algorithm)
}

/// Map OIDC claims onto the platform caller context. Falls back to the issuer
/// as tenant when no explicit `tenant_id` claim is present.
fn claims_to_context(claims: &Value, issuer: Option<&str>) -> TenantContext {
    let tenant_id = claims
        .get("tenant_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| issuer.map(str::to_string))
        .unwrap_or_else(|| "default".to_string());
    let role = claims
        .get("role")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Role>().ok())
        .unwrap_or(Role::Viewer);
    let datasource_ids = claims
        .get("datasource_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    TenantContext {
        tenant_id,
        user_id: claims
            .get("sub")
            .and_then(Value::as_str)
            .map(str::to_string),
        role,
        datasource_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use jsonwebtoken::{encode, EncodingKey, Header};

    const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";
    const ISSUER: &str = "https://idp.example.com";
    const AUDIENCE: &str = "dataaigateway";

    /// Static JWKS source for tests.
    struct StaticJwks(JwkSet);
    #[async_trait]
    impl JwksSource for StaticJwks {
        async fn jwks(&self) -> Result<JwkSet, PlatformError> {
            Ok(self.0.clone())
        }
    }

    fn jwks_with_kid(kid: &str) -> JwkSet {
        let k = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(SECRET);
        let json = format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","alg":"HS256","k":"{k}"}}]}}"#);
        serde_json::from_str(&json).expect("valid jwks")
    }

    fn verifier(kid: &str) -> OAuth2Auth {
        OAuth2Auth::new(
            Arc::new(StaticJwks(jwks_with_kid(kid))),
            Some(ISSUER.to_string()),
            Some(AUDIENCE.to_string()),
        )
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn token(kid: &str, iss: &str, aud: &str, secret: &[u8]) -> String {
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(kid.to_string());
        let claims = serde_json::json!({
            "sub": "u1",
            "iss": iss,
            "aud": aud,
            "exp": now() + 3600,
            "iat": now(),
            "tenant_id": "t1",
            "role": "operator",
            "datasource_ids": ["ds-a"],
        });
        encode(&header, &claims, &EncodingKey::from_secret(secret)).unwrap()
    }

    #[tokio::test]
    async fn valid_token_maps_claims_to_context() {
        let auth = verifier("k1");
        let jwt = token("k1", ISSUER, AUDIENCE, SECRET);
        let ctx = auth.verify(&jwt).await.unwrap();
        assert_eq!(ctx.tenant_id, "t1");
        assert_eq!(ctx.role, Role::Operator);
        assert_eq!(ctx.datasource_ids, vec!["ds-a".to_string()]);
        assert_eq!(ctx.user_id.as_deref(), Some("u1"));
    }

    #[tokio::test]
    async fn bad_signature_is_rejected() {
        let auth = verifier("k1");
        let jwt = token("k1", ISSUER, AUDIENCE, b"a-completely-different-secret-key");
        assert!(matches!(
            auth.verify(&jwt).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn wrong_issuer_is_rejected() {
        let auth = verifier("k1");
        let jwt = token("k1", "https://evil.example.com", AUDIENCE, SECRET);
        assert!(matches!(
            auth.verify(&jwt).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn wrong_audience_is_rejected() {
        let auth = verifier("k1");
        let jwt = token("k1", ISSUER, "some-other-api", SECRET);
        assert!(matches!(
            auth.verify(&jwt).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn unknown_kid_is_rejected() {
        let auth = verifier("k1");
        let jwt = token("k2", ISSUER, AUDIENCE, SECRET);
        assert!(matches!(
            auth.verify(&jwt).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn auth_method_declines_non_bearer() {
        let auth = verifier("k1");
        let headers = AuthHeaders::new(Some("Basic abc".into()), None);
        assert!(auth.authenticate(&headers).await.unwrap().is_none());
        let headers = AuthHeaders::new(None, None);
        assert!(auth.authenticate(&headers).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn auth_method_accepts_valid_bearer() {
        let auth = verifier("k1");
        let jwt = token("k1", ISSUER, AUDIENCE, SECRET);
        let headers = AuthHeaders::new(Some(format!("Bearer {jwt}")), None);
        let ctx = auth.authenticate(&headers).await.unwrap().unwrap();
        assert_eq!(ctx.tenant_id, "t1");
    }

    #[test]
    fn claims_without_tenant_fall_back_to_issuer() {
        let claims = serde_json::json!({"sub": "u", "iss": ISSUER});
        let ctx = claims_to_context(&claims, Some(ISSUER));
        assert_eq!(ctx.tenant_id, ISSUER);
        assert_eq!(ctx.role, Role::Viewer);
    }
}
