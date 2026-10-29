//! DB-backed identity guard (§23).
//!
//! Turns a verified JWT into the **live** account state: the role and tenant come
//! from `users`, and a deleted user or a bumped `token_version` is rejected even
//! while the token itself is still inside its `exp`. Every replica reads the same
//! PostgreSQL row, so there is no invalidation window between processes.

use async_trait::async_trait;
use platform_auth::{Claims, IdentityGuard};
use platform_core::{PlatformError, TenantContext};
use platform_storage::UserRepo;

/// Resolves `claims.sub` against `users` on every request.
#[derive(Clone)]
pub struct DbIdentity {
    users: UserRepo,
}

impl DbIdentity {
    pub fn new(users: UserRepo) -> Self {
        Self { users }
    }
}

#[async_trait]
impl IdentityGuard for DbIdentity {
    async fn resolve(&self, claims: &Claims) -> Result<TenantContext, PlatformError> {
        let user = self.users.get(&claims.sub).await?;
        let Some(user) = user else {
            metrics::counter!("platform_token_rejected_total", "reason" => "missing_user")
                .increment(1);
            return Err(PlatformError::Unauthorized);
        };
        if user.token_version != claims.token_version {
            metrics::counter!("platform_token_rejected_total", "reason" => "version_mismatch")
                .increment(1);
            return Err(PlatformError::Unauthorized);
        }
        Ok(TenantContext {
            tenant_id: user.tenant_id,
            user_id: Some(user.id),
            // §23.2: the database wins over the stale claim.
            role: user.role,
            datasource_ids: claims.datasource_ids.clone(),
        })
    }
}
