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
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use rust_mcp_sdk::auth::{AuthInfo, AuthProvider, AuthenticationError, OauthEndpoint};
use rust_mcp_sdk::mcp_http::{GenericBody, McpAppState, McpHttpError};
use serde_json::{Map, Value};

use platform_auth::AuthService;
use platform_core::Role;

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
}

impl JwtSdkAuthProvider {
    pub fn new(service: AuthService) -> Self {
        Self { service }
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

        let mut extra = Map::new();
        extra.insert(
            EXTRA_TENANT_ID.into(),
            Value::String(claims.tenant_id.clone()),
        );
        extra.insert(
            EXTRA_ROLE.into(),
            Value::String(claims.role.as_str().to_string()),
        );
        extra.insert(
            EXTRA_DATASOURCE_IDS.into(),
            Value::Array(
                claims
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
