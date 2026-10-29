//! Composite authentication chain (BE-13).
//!
//! Tries each configured [`AuthMethod`] in order — by convention
//! `JWT → API Key → OAuth2` — and passes the request as soon as one succeeds.
//! If every provider declines, the chain returns [`GatewayError::Unauthorized`].
//!
//! Each provider produces the same [`TenantContext`], so downstream code never
//! learns which method authenticated the caller.

use std::sync::Arc;

use async_trait::async_trait;
use platform_core::TenantContext;

use crate::error::GatewayError;
use crate::middleware::api_key::ApiKeyAuth;
use crate::middleware::auth::JwtAuth;

/// The credential-bearing headers of an inbound request.
#[derive(Debug, Clone, Default)]
pub struct AuthHeaders {
    /// Value of `Authorization` (JWT or OAuth2 bearer).
    pub authorization: Option<String>,
    /// Value of `X-API-Key`.
    pub api_key: Option<String>,
}

impl AuthHeaders {
    pub fn new(authorization: Option<String>, api_key: Option<String>) -> Self {
        Self {
            authorization,
            api_key,
        }
    }
}

/// One link in the authentication chain.
///
/// Named `AuthMethod` (not `AuthProvider`) to avoid colliding with
/// `rust_mcp_sdk::auth::AuthProvider`, which the MCP HTTP transport uses.
#[async_trait]
pub trait AuthMethod: Send + Sync {
    /// Stable identifier (`"jwt"`, `"api_key"`, `"oauth2"`).
    fn name(&self) -> &'static str;

    /// `Ok(Some(ctx))` = authenticated. `Ok(None)` = not applicable or invalid,
    /// so the chain should try the next provider. `Err` = infrastructure
    /// failure that aborts the chain.
    async fn authenticate(
        &self,
        headers: &AuthHeaders,
    ) -> Result<Option<TenantContext>, GatewayError>;
}

/// JWT bearer provider.
pub struct JwtProvider {
    auth: JwtAuth,
}

impl JwtProvider {
    pub fn new(auth: JwtAuth) -> Self {
        Self { auth }
    }
}

#[async_trait]
impl AuthMethod for JwtProvider {
    fn name(&self) -> &'static str {
        "jwt"
    }

    async fn authenticate(
        &self,
        headers: &AuthHeaders,
    ) -> Result<Option<TenantContext>, GatewayError> {
        let Some(header) = headers.authorization.as_deref() else {
            return Ok(None);
        };
        match self.auth.authenticate(Some(header)).await {
            Ok(ctx) => Ok(Some(ctx)),
            // An invalid token is not a hard failure: let the next provider try.
            Err(GatewayError::Unauthorized) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// API Key (`X-API-Key`) provider.
pub struct ApiKeyProvider {
    auth: ApiKeyAuth,
}

impl ApiKeyProvider {
    pub fn new(auth: ApiKeyAuth) -> Self {
        Self { auth }
    }
}

#[async_trait]
impl AuthMethod for ApiKeyProvider {
    fn name(&self) -> &'static str {
        "api_key"
    }

    async fn authenticate(
        &self,
        headers: &AuthHeaders,
    ) -> Result<Option<TenantContext>, GatewayError> {
        let Some(key) = headers.api_key.as_deref() else {
            return Ok(None);
        };
        match self.auth.authenticate(Some(key)).await {
            Ok(ctx) => Ok(Some(ctx)),
            Err(GatewayError::Unauthorized) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Ordered authentication chain.
pub struct CompositeAuth {
    providers: Vec<Arc<dyn AuthMethod>>,
}

impl CompositeAuth {
    pub fn new(providers: Vec<Arc<dyn AuthMethod>>) -> Self {
        Self { providers }
    }

    /// The default ordering: JWT, then API Key.
    pub fn with_defaults(jwt: JwtAuth, api_key: ApiKeyAuth) -> Self {
        Self::new(vec![
            Arc::new(JwtProvider::new(jwt)),
            Arc::new(ApiKeyProvider::new(api_key)),
        ])
    }

    /// Add a provider to the end of the chain (e.g. OAuth2).
    pub fn push(&mut self, provider: Arc<dyn AuthMethod>) {
        self.providers.push(provider);
    }

    /// Provider names in attempt order (for diagnostics).
    pub fn provider_names(&self) -> Vec<&'static str> {
        self.providers.iter().map(|p| p.name()).collect()
    }

    /// Run the chain; the first provider to authenticate wins.
    pub async fn authenticate(&self, headers: &AuthHeaders) -> Result<TenantContext, GatewayError> {
        for provider in &self.providers {
            if let Some(ctx) = provider.authenticate(headers).await? {
                return Ok(ctx);
            }
        }
        Err(GatewayError::Unauthorized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    fn jwt() -> JwtAuth {
        JwtAuth::new(platform_auth::AuthService::new("unit-test-secret", 3600))
    }

    /// Always-declining provider, to test chain exhaustion / ordering.
    struct Deny;
    #[async_trait]
    impl AuthMethod for Deny {
        fn name(&self) -> &'static str {
            "deny"
        }
        async fn authenticate(
            &self,
            _headers: &AuthHeaders,
        ) -> Result<Option<TenantContext>, GatewayError> {
            Ok(None)
        }
    }

    /// Always-succeeding provider with a fixed tenant.
    struct Allow(&'static str);
    #[async_trait]
    impl AuthMethod for Allow {
        fn name(&self) -> &'static str {
            "allow"
        }
        async fn authenticate(
            &self,
            _headers: &AuthHeaders,
        ) -> Result<Option<TenantContext>, GatewayError> {
            Ok(Some(TenantContext::new(self.0, Role::Viewer)))
        }
    }

    /// Infrastructure-failure provider.
    struct Boom;
    #[async_trait]
    impl AuthMethod for Boom {
        fn name(&self) -> &'static str {
            "boom"
        }
        async fn authenticate(
            &self,
            _headers: &AuthHeaders,
        ) -> Result<Option<TenantContext>, GatewayError> {
            Err(GatewayError::Platform(
                platform_core::PlatformError::Internal("backend down".into()),
            ))
        }
    }

    fn api_key_auth() -> ApiKeyAuth {
        struct V;
        #[async_trait]
        impl crate::middleware::api_key::ApiKeyVerifier for V {
            async fn verify(
                &self,
                raw_key: &str,
            ) -> Result<
                Option<crate::middleware::api_key::ApiKeyPrincipal>,
                platform_core::PlatformError,
            > {
                if raw_key == "pk_valid" {
                    Ok(Some(crate::middleware::api_key::ApiKeyPrincipal {
                        key_id: "key-api".into(),
                        tenant_id: "t-api".into(),
                        role: Role::Operator,
                        datasource_ids: vec![],
                    }))
                } else {
                    Ok(None)
                }
            }
        }
        ApiKeyAuth::new(Arc::new(V))
    }

    #[tokio::test]
    async fn jwt_succeeds_first() {
        let service = platform_auth::AuthService::new("unit-test-secret", 3600);
        let token = service
            .issue_token("u1", "t-jwt", Role::Admin, vec![])
            .unwrap();
        let chain = CompositeAuth::with_defaults(jwt(), api_key_auth());
        let headers = AuthHeaders::new(Some(format!("Bearer {token}")), None);
        let ctx = chain.authenticate(&headers).await.unwrap();
        assert_eq!(ctx.tenant_id, "t-jwt");
    }

    #[tokio::test]
    async fn api_key_succeeds_when_jwt_absent() {
        let chain = CompositeAuth::with_defaults(jwt(), api_key_auth());
        let headers = AuthHeaders::new(None, Some("pk_valid".into()));
        let ctx = chain.authenticate(&headers).await.unwrap();
        assert_eq!(ctx.tenant_id, "t-api");
        assert_eq!(ctx.role, Role::Operator);
    }

    #[tokio::test]
    async fn invalid_jwt_falls_through_to_api_key() {
        let chain = CompositeAuth::with_defaults(jwt(), api_key_auth());
        let headers = AuthHeaders::new(Some("Bearer garbage".into()), Some("pk_valid".into()));
        let ctx = chain.authenticate(&headers).await.unwrap();
        assert_eq!(ctx.tenant_id, "t-api");
    }

    #[tokio::test]
    async fn all_decline_is_unauthorized() {
        let chain = CompositeAuth::with_defaults(jwt(), api_key_auth());
        let headers = AuthHeaders::new(None, None);
        assert!(matches!(
            chain.authenticate(&headers).await,
            Err(GatewayError::Unauthorized)
        ));
        let headers = AuthHeaders::new(Some("Bearer nope".into()), Some("pk_bad".into()));
        assert!(matches!(
            chain.authenticate(&headers).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn provider_order_is_respected() {
        let chain = CompositeAuth::new(vec![
            Arc::new(Deny),
            Arc::new(Allow("t-second")),
            Arc::new(Allow("t-third")),
        ]);
        assert_eq!(chain.provider_names(), vec!["deny", "allow", "allow"]);
        let ctx = chain.authenticate(&AuthHeaders::default()).await.unwrap();
        assert_eq!(ctx.tenant_id, "t-second");
    }

    #[tokio::test]
    async fn infrastructure_error_aborts_chain() {
        let chain = CompositeAuth::new(vec![Arc::new(Boom), Arc::new(Allow("t-later"))]);
        assert!(matches!(
            chain.authenticate(&AuthHeaders::default()).await,
            Err(GatewayError::Platform(_))
        ));
    }
}
