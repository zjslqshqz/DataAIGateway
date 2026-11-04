//! MCP 面认证：Bearer JWT / `pk_` API key → `TenantContext`（interfaces §6.1 / §18.2 / §23）。
//!
//! rmcp 的 Streamable HTTP 服务没有 SDK 式的认证钩子：身份由入口中间件
//! （`rmcp_http::auth_layer`）解析后写进 request extensions。本模块只做
//! 「令牌 → 调用者身份」的映射，不依赖任何 MCP SDK 类型。

use std::sync::Arc;

use async_trait::async_trait;

use platform_auth::AuthService;
use platform_core::TenantContext;

use crate::middleware::api_key::ApiKeyVerifier;
use crate::rmcp_http::TenantResolver;

/// Prefix of every API-key plaintext (see ApiKeyRepo::create).
pub const API_KEY_PREFIX: &str = "pk_";

/// Verifies platform JWTs and rebuilds the caller context.
#[derive(Clone)]
pub struct JwtMcpAuth {
    service: AuthService,
    /// §23: live account state overrides the claims when present.
    identity: Option<Arc<dyn platform_auth::IdentityGuard>>,
}

impl JwtMcpAuth {
    pub fn new(service: AuthService) -> Self {
        Self {
            service,
            identity: None,
        }
    }

    /// Re-resolve the principal on every MCP request (production wiring).
    pub fn with_identity(mut self, identity: Arc<dyn platform_auth::IdentityGuard>) -> Self {
        self.identity = Some(identity);
        self
    }

    /// Verify a bearer JWT and return the caller context.
    ///
    /// `None` covers both an invalid/expired token and a principal that the
    /// identity guard rejects (revoked, deleted, demoted past the token's role):
    /// the MCP entry point treats both as unauthenticated.
    pub async fn verify(&self, token: &str) -> Option<TenantContext> {
        let claims = self.service.verify_jwt(token).ok()?;
        // §23: a revoked / deleted / demoted principal is rejected or downgraded
        // here, before the request ever reaches the MCP handler.
        match &self.identity {
            Some(identity) => identity.resolve(&claims).await.ok(),
            None => Some(claims.to_tenant_context()),
        }
    }
}

/// Routes "Authorization: Bearer pk_..." to API keys and everything else to the
/// platform JWT verifier (interfaces 18.2).
///
/// API keys are looked up on **every** request (no TTL cache): revocation takes
/// effect immediately, which is the whole point of giving agents their own
/// credential.
#[derive(Clone)]
pub struct CompositeMcpAuth {
    jwt: JwtMcpAuth,
    api_keys: Arc<dyn ApiKeyVerifier>,
}

impl CompositeMcpAuth {
    pub fn new(jwt: JwtMcpAuth, api_keys: Arc<dyn ApiKeyVerifier>) -> Self {
        Self { jwt, api_keys }
    }

    /// Resolve a bearer token (JWT or `pk_` API key) to a tenant context.
    ///
    /// Used by the MCP listener (interfaces §6.1/§7) so every transport shares
    /// the exact same authentication and tenant mapping as the REST surface.
    pub async fn resolve_tenant(&self, token: &str) -> Option<TenantContext> {
        if !token.starts_with(API_KEY_PREFIX) {
            return self.jwt.verify(token).await;
        }

        let principal = self.api_keys.verify(token).await.ok().flatten()?;
        Some(TenantContext {
            tenant_id: principal.tenant_id,
            // An API key is not a person: user_id stays empty so audit rows
            // never attribute an agent's call to a human account.
            user_id: None,
            role: principal.role,
            datasource_ids: principal.datasource_ids,
        })
    }
}

#[async_trait]
impl TenantResolver for CompositeMcpAuth {
    async fn resolve(&self, token: &str) -> Option<TenantContext> {
        self.resolve_tenant(token).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    fn service() -> AuthService {
        AuthService::new("unit-test-secret", 3600)
    }

    #[tokio::test]
    async fn jwt_carries_tenant_context() {
        let svc = service();
        let token = svc
            .issue_token("alice", "t1", Role::Operator, vec!["ds-a".into()])
            .unwrap();
        let ctx = JwtMcpAuth::new(service()).verify(&token).await.unwrap();

        assert_eq!(ctx.tenant_id, "t1");
        assert_eq!(ctx.user_id.as_deref(), Some("alice"));
        assert_eq!(ctx.role, Role::Operator);
        assert_eq!(ctx.datasource_ids, vec!["ds-a".to_string()]);
        assert!(ctx.allows_datasource("ds-a"));
    }

    #[tokio::test]
    async fn invalid_token_is_rejected() {
        let provider = JwtMcpAuth::new(service());
        assert!(provider.verify("garbage").await.is_none());
    }

    struct StaticKeys;

    #[async_trait]
    impl crate::middleware::api_key::ApiKeyVerifier for StaticKeys {
        async fn verify(
            &self,
            raw_key: &str,
        ) -> Result<Option<crate::middleware::api_key::ApiKeyPrincipal>, platform_core::PlatformError>
        {
            if raw_key == "pk_live" {
                Ok(Some(crate::middleware::api_key::ApiKeyPrincipal {
                    key_id: "key-9".into(),
                    tenant_id: "t-api".into(),
                    role: Role::Operator,
                    datasource_ids: vec!["ds-a".into()],
                }))
            } else {
                Ok(None)
            }
        }
    }

    fn composite() -> CompositeMcpAuth {
        CompositeMcpAuth::new(JwtMcpAuth::new(service()), Arc::new(StaticKeys))
    }

    /// §18.2: a `pk_` token authenticates as an agent, not as a person.
    #[tokio::test]
    async fn api_key_token_yields_agent_context() {
        let ctx = composite().resolve_tenant("pk_live").await.unwrap();
        assert!(
            ctx.user_id.is_none(),
            "an API key must not impersonate a user"
        );
        assert_eq!(ctx.tenant_id, "t-api");
        assert_eq!(ctx.role, Role::Operator);
        assert_eq!(ctx.datasource_ids, vec!["ds-a".to_string()]);
    }

    /// Revoked / unknown keys fail closed; JWTs still go through the JWT branch.
    #[tokio::test]
    async fn unknown_key_is_rejected_and_jwt_still_works() {
        assert!(composite().resolve_tenant("pk_revoked").await.is_none());

        let token = service()
            .issue_token("alice", "t1", Role::Viewer, Vec::new())
            .unwrap();
        let ctx = composite().resolve_tenant(&token).await.unwrap();
        assert_eq!(ctx.user_id.as_deref(), Some("alice"));
    }

    /// The trait object used by the HTTP layer resolves through the same path.
    #[tokio::test]
    async fn tenant_resolver_trait_uses_the_same_mapping() {
        let resolver: Arc<dyn TenantResolver> = Arc::new(composite());
        let ctx = resolver.resolve("pk_live").await.unwrap();
        assert_eq!(ctx.tenant_id, "t-api");
    }
}
