//! Authentication middleware core (BE-06, extended by BE-13).
//!
//! BE-13 adds API Key and OAuth2 as additional links in the same chain; every
//! link produces the same mechanism-independent [`TenantContext`], so downstream
//! code never learns how the caller authenticated.

use std::sync::Arc;

use platform_auth::{AuthService, IdentityGuard};
use platform_core::TenantContext;

use crate::error::GatewayError;

/// Extract the token from an `Authorization` header value
/// (`Bearer <token>`), case-insensitively.
pub fn extract_bearer(header_value: &str) -> Result<&str, GatewayError> {
    let mut parts = header_value.splitn(2, ' ');
    match (parts.next(), parts.next()) {
        (Some(scheme), Some(token))
            if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() =>
        {
            Ok(token.trim())
        }
        _ => Err(GatewayError::Unauthorized),
    }
}

/// JWT bearer authentication. Cheap to clone; share via application state.
#[derive(Clone)]
pub struct JwtAuth {
    service: AuthService,
    /// §23: when present, the live account state overrides the claims.
    identity: Option<Arc<dyn IdentityGuard>>,
}

impl JwtAuth {
    pub fn new(service: AuthService) -> Self {
        Self {
            service,
            identity: None,
        }
    }

    /// Re-resolve the principal on every request (production wiring).
    pub fn with_identity(mut self, identity: Arc<dyn IdentityGuard>) -> Self {
        self.identity = Some(identity);
        self
    }

    /// Underlying service (used by the login endpoint to mint tokens).
    pub fn service(&self) -> &AuthService {
        &self.service
    }

    /// Authenticate an optional `Authorization` header into a [`TenantContext`].
    ///
    /// Missing header, wrong scheme, an invalid signature or an expired token all
    /// collapse to [`GatewayError::Unauthorized`] — callers must not reveal which.
    pub async fn authenticate(
        &self,
        authorization: Option<&str>,
    ) -> Result<TenantContext, GatewayError> {
        let header = authorization.ok_or(GatewayError::Unauthorized)?;
        let token = extract_bearer(header)?;
        let claims = self
            .service
            .verify_jwt(token)
            .map_err(|_| GatewayError::Unauthorized)?;
        match &self.identity {
            Some(identity) => identity
                .resolve(&claims)
                .await
                .map_err(|_| GatewayError::Unauthorized),
            None => Ok(claims.to_tenant_context()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    fn auth() -> JwtAuth {
        JwtAuth::new(AuthService::new("unit-test-secret", 3600))
    }

    #[test]
    fn extract_bearer_ok() {
        assert_eq!(extract_bearer("Bearer abc.def.ghi").unwrap(), "abc.def.ghi");
        assert_eq!(extract_bearer("bearer token").unwrap(), "token");
    }

    #[test]
    fn extract_bearer_rejects_bad_scheme() {
        assert!(matches!(
            extract_bearer("Basic abc"),
            Err(GatewayError::Unauthorized)
        ));
        assert!(matches!(
            extract_bearer("Bearer "),
            Err(GatewayError::Unauthorized)
        ));
        assert!(matches!(
            extract_bearer("nonsense"),
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn missing_header_is_unauthorized() {
        assert!(matches!(
            auth().authenticate(None).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn valid_token_yields_context() {
        let a = auth();
        let token = a
            .service()
            .issue_token("u1", "t1", Role::Admin, vec!["ds-a".into()])
            .unwrap();
        let header = format!("Bearer {token}");
        let ctx = a.authenticate(Some(&header)).await.unwrap();
        assert_eq!(ctx.tenant_id, "t1");
        assert_eq!(ctx.user_id.as_deref(), Some("u1"));
        assert_eq!(ctx.role, Role::Admin);
    }

    #[tokio::test]
    async fn tampered_token_is_unauthorized() {
        let a = auth();
        let token = a
            .service()
            .issue_token("u1", "t1", Role::Viewer, vec![])
            .unwrap();
        let tampered = format!("Bearer {token}x");
        assert!(matches!(
            a.authenticate(Some(&tampered)).await,
            Err(GatewayError::Unauthorized)
        ));
    }
}
