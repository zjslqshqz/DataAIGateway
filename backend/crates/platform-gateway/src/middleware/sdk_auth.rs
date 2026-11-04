//! Bridges the platform's JWT auth into `rust-mcp-sdk`'s HTTP auth hook (BE-05/13).
//!
//! The SDK's MCP HTTP layer authenticates a request by calling
//! [`AuthProvider::verify_token`] on the configured provider; the resulting
//! [`AuthInfo`] is stored per session and surfaced to the [`ServerHandler`] via
//! `runtime.auth_info_cloned()`. This adapter turns a platform JWT into an
//! `AuthInfo` whose `extra` map carries the tenant/role/data-source allow-list,
//! so [`crate::handler::GatewayServerHandler`] can rebuild a
//! [`platform_core::TenantContext`].
//!
//! [`ServerHandler`]: rust_mcp_sdk::mcp_server::ServerHandler

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use rust_mcp_sdk::auth::{AuthInfo, AuthProvider, AuthenticationError, OauthEndpoint};
use rust_mcp_sdk::mcp_http::{GenericBody, McpAppState, McpHttpError};
use serde_json::{Map, Value};

use platform_auth::AuthService;
use platform_core::Role;

use crate::middleware::api_key::ApiKeyVerifier;

/// Key under which the platform tenant id is stored in `AuthInfo.extra`.
pub const EXTRA_TENANT_ID: &str = "platform_tenant_id";
/// Key for the caller role.
pub const EXTRA_ROLE: &str = "platform_role";
/// Key for the per-data-source allow-list.
pub const EXTRA_DATASOURCE_IDS: &str = "platform_datasource_ids";

/// `AuthProvider` that verifies platform JWTs.
///
/// Only bearer-token verification is implemented; the OAuth endpoint surface is
/// deliberately unsupported (the platform issues tokens itself via BE-10).
#[derive(Clone)]
pub struct JwtSdkAuthProvider {
    service: AuthService,
    /// §23: live account state overrides the claims when present.
    identity: Option<std::sync::Arc<dyn platform_auth::IdentityGuard>>,
}

impl JwtSdkAuthProvider {
    pub fn new(service: AuthService) -> Self {
        Self {
            service,
            identity: None,
        }
    }

    /// Re-resolve the principal on every MCP request (production wiring).
    pub fn with_identity(
        mut self,
        identity: std::sync::Arc<dyn platform_auth::IdentityGuard>,
    ) -> Self {
        self.identity = Some(identity);
        self
    }

    /// Reconstruct a [`platform_core::TenantContext`] from an [`AuthInfo`]
    /// produced by [`JwtSdkAuthProvider`]. Returns `None` when the tenant marker
    /// is absent (e.g. an `AuthInfo` from a different provider).
    pub fn tenant_from_auth_info(info: &AuthInfo) -> Option<TenantParts> {
        let extra = info.extra.as_ref()?;
        let tenant_id = extra.get(EXTRA_TENANT_ID)?.as_str()?.to_string();
        let role = extra
            .get(EXTRA_ROLE)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Role>().ok())
            .unwrap_or(Role::Viewer);
        let datasource_ids = extra
            .get(EXTRA_DATASOURCE_IDS)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Some(TenantParts {
            tenant_id,
            user_id: info.user_id.clone(),
            role,
            datasource_ids,
        })
    }
}

/// Tenant fields extracted from an `AuthInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantParts {
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub role: Role,
    pub datasource_ids: Vec<String>,
}

impl From<TenantParts> for platform_core::TenantContext {
    fn from(parts: TenantParts) -> Self {
        platform_core::TenantContext {
            tenant_id: parts.tenant_id,
            user_id: parts.user_id,
            role: parts.role,
            datasource_ids: parts.datasource_ids,
        }
    }
}

#[async_trait]
impl AuthProvider for JwtSdkAuthProvider {
    async fn verify_token(&self, access_token: String) -> Result<AuthInfo, AuthenticationError> {
        let claims = self.service.verify_jwt(&access_token).map_err(|_| {
            AuthenticationError::InvalidOrExpiredToken("invalid or expired platform token".into())
        })?;

        // §23: a revoked / deleted / demoted principal is rejected or downgraded
        // here, before the MCP transport ever sees the token.
        let context = match &self.identity {
            Some(identity) => identity.resolve(&claims).await.map_err(|_| {
                AuthenticationError::InvalidOrExpiredToken(
                    "invalid or expired platform token".into(),
                )
            })?,
            None => claims.to_tenant_context(),
        };

        let mut extra = Map::new();
        extra.insert(
            EXTRA_TENANT_ID.into(),
            Value::String(context.tenant_id.clone()),
        );
        extra.insert(
            EXTRA_ROLE.into(),
            Value::String(context.role.as_str().to_string()),
        );
        extra.insert(
            EXTRA_DATASOURCE_IDS.into(),
            Value::Array(
                context
                    .datasource_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );

        let expires_at = UNIX_EPOCH.checked_add(Duration::from_secs(claims.exp));

        Ok(AuthInfo {
            token_unique_id: claims.sub.clone(),
            client_id: None,
            user_id: Some(claims.sub),
            scopes: Some(vec![claims.role.as_str().to_string()]),
            expires_at,
            audience: None,
            extra: Some(extra),
        })
    }

    fn auth_endpoints(&self) -> Option<&HashMap<String, OauthEndpoint>> {
        None
    }

    async fn handle_request(
        &self,
        _request: http::Request<&str>,
        _state: std::sync::Arc<McpAppState>,
    ) -> Result<http::Response<GenericBody>, McpHttpError> {
        Err(McpHttpError::HttpError(
            "OAuth endpoints are not served by this provider".into(),
        ))
    }

    fn protected_resource_metadata_url(&self) -> Option<&str> {
        None
    }
}

/// Prefix of every API-key plaintext (see ApiKeyRepo::create).
pub const API_KEY_PREFIX: &str = "pk_";

/// Routes "Authorization: Bearer pk_..." to API keys and everything else to the
/// platform JWT verifier (interfaces 18.2). Both branches produce the same
/// AuthInfo shape, so the handler rebuilds an identical TenantContext.
///
/// API keys are looked up on **every** request (no TTL cache): revocation takes
/// effect immediately, which is the whole point of giving agents their own
/// credential.
#[derive(Clone)]
pub struct CompositeSdkAuthProvider {
    jwt: JwtSdkAuthProvider,
    api_keys: Arc<dyn ApiKeyVerifier>,
}

impl CompositeSdkAuthProvider {
    pub fn new(jwt: JwtSdkAuthProvider, api_keys: Arc<dyn ApiKeyVerifier>) -> Self {
        Self { jwt, api_keys }
    }

    /// Resolve a bearer token (JWT or `pk_` API key) to a tenant context.
    ///
    /// Used by the rmcp dual-stack listener (interfaces §6.1/§7) so both
    /// listeners share the exact same authentication and tenant mapping.
    pub async fn resolve_tenant(&self, token: &str) -> Option<platform_core::TenantContext> {
        let info = self.verify_token(token.to_string()).await.ok()?;
        JwtSdkAuthProvider::tenant_from_auth_info(&info).map(Into::into)
    }
}

#[async_trait]
impl AuthProvider for CompositeSdkAuthProvider {
    async fn verify_token(&self, access_token: String) -> Result<AuthInfo, AuthenticationError> {
        if !access_token.starts_with(API_KEY_PREFIX) {
            return self.jwt.verify_token(access_token).await;
        }

        let principal = self
            .api_keys
            .verify(&access_token)
            .await
            .map_err(|_| {
                AuthenticationError::InvalidOrExpiredToken("api key lookup failed".into())
            })?
            .ok_or_else(|| {
                AuthenticationError::InvalidOrExpiredToken("unknown or revoked api key".into())
            })?;

        let mut extra = Map::new();
        extra.insert(
            EXTRA_TENANT_ID.into(),
            Value::String(principal.tenant_id.clone()),
        );
        extra.insert(
            EXTRA_ROLE.into(),
            Value::String(principal.role.as_str().to_string()),
        );
        extra.insert(
            EXTRA_DATASOURCE_IDS.into(),
            Value::Array(
                principal
                    .datasource_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );

        Ok(AuthInfo {
            token_unique_id: principal.key_id.clone(),
            client_id: None,
            // An API key is not a person: user_id stays empty so audit rows
            // never attribute an agent's call to a human account.
            user_id: None,
            scopes: Some(vec![principal.role.as_str().to_string()]),
            expires_at: None,
            audience: None,
            extra: Some(extra),
        })
    }

    fn auth_endpoints(&self) -> Option<&HashMap<String, OauthEndpoint>> {
        None
    }

    async fn handle_request(
        &self,
        _request: http::Request<&str>,
        _state: std::sync::Arc<McpAppState>,
    ) -> Result<http::Response<GenericBody>, McpHttpError> {
        Err(McpHttpError::HttpError(
            "OAuth endpoints are not served by this provider".into(),
        ))
    }

    fn protected_resource_metadata_url(&self) -> Option<&str> {
        None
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
    async fn verify_token_carries_tenant_in_extra() {
        let svc = service();
        let token = svc
            .issue_token("alice", "t1", Role::Operator, vec!["ds-a".into()])
            .unwrap();
        let provider = JwtSdkAuthProvider::new(service());
        let info = provider.verify_token(token).await.unwrap();

        assert_eq!(info.user_id.as_deref(), Some("alice"));
        let parts = JwtSdkAuthProvider::tenant_from_auth_info(&info).unwrap();
        assert_eq!(parts.tenant_id, "t1");
        assert_eq!(parts.role, Role::Operator);
        assert_eq!(parts.datasource_ids, vec!["ds-a".to_string()]);

        let ctx: platform_core::TenantContext = parts.into();
        assert!(ctx.allows_datasource("ds-a"));
    }

    #[tokio::test]
    async fn invalid_token_is_rejected() {
        let provider = JwtSdkAuthProvider::new(service());
        assert!(provider.verify_token("garbage".into()).await.is_err());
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

    fn composite() -> CompositeSdkAuthProvider {
        CompositeSdkAuthProvider::new(JwtSdkAuthProvider::new(service()), Arc::new(StaticKeys))
    }

    /// §18.2: a `pk_` token authenticates as an agent, not as a person.
    #[tokio::test]
    async fn api_key_token_yields_agent_context() {
        let info = composite().verify_token("pk_live".into()).await.unwrap();
        assert_eq!(info.token_unique_id, "key-9");
        assert!(
            info.user_id.is_none(),
            "an API key must not impersonate a user"
        );
        let parts = JwtSdkAuthProvider::tenant_from_auth_info(&info).unwrap();
        assert_eq!(parts.tenant_id, "t-api");
        assert_eq!(parts.role, Role::Operator);
        assert_eq!(parts.datasource_ids, vec!["ds-a".to_string()]);
    }

    /// Revoked / unknown keys fail closed; JWTs still go through the JWT branch.
    #[tokio::test]
    async fn unknown_key_is_rejected_and_jwt_still_works() {
        assert!(composite().verify_token("pk_revoked".into()).await.is_err());

        let token = service()
            .issue_token("alice", "t1", Role::Viewer, Vec::new())
            .unwrap();
        let info = composite().verify_token(token).await.unwrap();
        assert_eq!(info.user_id.as_deref(), Some("alice"));
    }

    #[test]
    fn tenant_from_auth_info_without_marker_is_none() {
        let info = AuthInfo {
            token_unique_id: "x".into(),
            client_id: None,
            user_id: None,
            scopes: None,
            expires_at: None,
            audience: None,
            extra: None,
        };
        assert!(JwtSdkAuthProvider::tenant_from_auth_info(&info).is_none());
    }
}
