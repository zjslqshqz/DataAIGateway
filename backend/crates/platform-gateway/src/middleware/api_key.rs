//! API Key authentication (BE-13).
//!
//! Sits alongside [`crate::middleware::auth::JwtAuth`] in the auth chain and
//! produces the same mechanism-independent [`TenantContext`]. The raw key is
//! hashed by `platform_storage::hash_api_key` (the single source of truth) and
//! looked up through [`ApiKeyVerifier`], so the middleware is unit-testable
//! without a database.

use std::sync::Arc;

use async_trait::async_trait;
use platform_core::{PlatformError, TenantContext};

use crate::error::GatewayError;

/// The identity a verified API key resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyPrincipal {
    /// Id of the key row — surfaced as `AuthInfo.token_unique_id` so audit and
    /// logs can tell two agents of the same tenant apart.
    pub key_id: String,
    pub tenant_id: String,
    pub role: platform_core::Role,
    pub datasource_ids: Vec<String>,
}

impl ApiKeyPrincipal {
    /// Project onto the shared caller context.
    pub fn to_tenant_context(&self) -> TenantContext {
        TenantContext {
            tenant_id: self.tenant_id.clone(),
            user_id: None,
            role: self.role,
            datasource_ids: self.datasource_ids.clone(),
        }
    }
}

/// Looks up a raw API key. `Ok(None)` = unknown / disabled / revoked.
#[async_trait]
pub trait ApiKeyVerifier: Send + Sync {
    async fn verify(&self, raw_key: &str) -> Result<Option<ApiKeyPrincipal>, PlatformError>;
}

/// API Key authentication middleware core. Accepts the value of the
/// `X-API-Key` header.
#[derive(Clone)]
pub struct ApiKeyAuth {
    verifier: Arc<dyn ApiKeyVerifier>,
}

impl ApiKeyAuth {
    pub fn new(verifier: Arc<dyn ApiKeyVerifier>) -> Self {
        Self { verifier }
    }

    /// Authenticate an optional `X-API-Key` header value into a [`TenantContext`].
    ///
    /// A missing/empty header, an unknown key or a revoked key all collapse to
    /// [`GatewayError::Unauthorized`].
    pub async fn authenticate(&self, header: Option<&str>) -> Result<TenantContext, GatewayError> {
        let raw = header.map(str::trim).filter(|k| !k.is_empty());
        let raw = raw.ok_or(GatewayError::Unauthorized)?;
        match self.verifier.verify(raw).await? {
            Some(principal) => Ok(principal.to_tenant_context()),
            None => Err(GatewayError::Unauthorized),
        }
    }
}

/// [`ApiKeyVerifier`] backed by the platform metadata database
/// (`platform_storage::ApiKeyRepo`). Wire this in `platform-server`.
pub struct StorageApiKeyVerifier {
    repo: platform_storage::ApiKeyRepo,
}

impl StorageApiKeyVerifier {
    pub fn new(repo: platform_storage::ApiKeyRepo) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl ApiKeyVerifier for StorageApiKeyVerifier {
    async fn verify(&self, raw_key: &str) -> Result<Option<ApiKeyPrincipal>, PlatformError> {
        Ok(self.repo.verify(raw_key).await?.map(|key| ApiKeyPrincipal {
            key_id: key.id,
            tenant_id: key.tenant_id,
            role: key.role,
            datasource_ids: key.datasource_ids,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;
    use std::collections::HashMap;

    struct MockVerifier {
        keys: HashMap<String, ApiKeyPrincipal>,
    }

    #[async_trait]
    impl ApiKeyVerifier for MockVerifier {
        async fn verify(&self, raw_key: &str) -> Result<Option<ApiKeyPrincipal>, PlatformError> {
            Ok(self.keys.get(raw_key).cloned())
        }
    }

    fn auth() -> ApiKeyAuth {
        let mut keys = HashMap::new();
        keys.insert(
            "pk_valid".to_string(),
            ApiKeyPrincipal {
                key_id: "key-1".into(),
                tenant_id: "t1".into(),
                role: Role::Operator,
                datasource_ids: vec!["ds-a".into()],
            },
        );
        ApiKeyAuth::new(Arc::new(MockVerifier { keys }))
    }

    #[tokio::test]
    async fn valid_key_yields_context() {
        let ctx = auth().authenticate(Some("pk_valid")).await.unwrap();
        assert_eq!(ctx.tenant_id, "t1");
        assert_eq!(ctx.role, Role::Operator);
        assert_eq!(ctx.datasource_ids, vec!["ds-a".to_string()]);
        assert!(ctx.user_id.is_none());
    }

    #[tokio::test]
    async fn missing_key_is_unauthorized() {
        assert!(matches!(
            auth().authenticate(None).await,
            Err(GatewayError::Unauthorized)
        ));
        assert!(matches!(
            auth().authenticate(Some("   ")).await,
            Err(GatewayError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn unknown_key_is_unauthorized() {
        assert!(matches!(
            auth().authenticate(Some("pk_ghost")).await,
            Err(GatewayError::Unauthorized)
        ));
    }
}
