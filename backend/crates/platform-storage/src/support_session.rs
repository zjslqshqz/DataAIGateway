//! Time-boxed read-only cross-tenant support access (`interfaces.md` §30).
//!
//! A row is a **window**, not a credential: the operator keeps using their own
//! JWT and adds `X-Support-Session`. Validity is derived from the row
//! (`revoked_at IS NULL AND expires_at > NOW()`), so revocation takes effect on
//! the very next request and expiry needs no background job.

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use sqlx::PgPool;

/// One support window.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SupportSession {
    pub id: String,
    pub actor_user_id: String,
    pub actor_tenant: String,
    pub target_tenant: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Payload for [`SupportSessionRepo::create`].
#[derive(Debug, Clone)]
pub struct NewSupportSession {
    pub actor_user_id: String,
    pub actor_tenant: String,
    pub target_tenant: String,
    pub reason: String,
    pub ttl_secs: i64,
}

#[derive(Clone)]
pub struct SupportSessionRepo {
    pool: PgPool,
}

impl SupportSessionRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Open a window; returns the stored row (with the server-side timestamps).
    pub async fn create(&self, new: &NewSupportSession) -> Result<SupportSession, PlatformError> {
        let row = sqlx::query_as::<_, SupportSession>(
            "INSERT INTO support_sessions (id, actor_user_id, actor_tenant, target_tenant, reason, expires_at) \
             VALUES ($1, $2, $3, $4, $5, NOW() + ($6 || ' seconds')::interval) \
             RETURNING id, actor_user_id, actor_tenant, target_tenant, reason, created_at, \
                       expires_at, revoked_at",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&new.actor_user_id)
        .bind(&new.actor_tenant)
        .bind(&new.target_tenant)
        .bind(&new.reason)
        .bind(new.ttl_secs.to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(row)
    }

    /// Resolve a session **for this exact actor**, or `None`.
    ///
    /// Deliberately one query: an id that is unknown, expired, revoked, or owned
    /// by somebody else all look identical to the caller, so a leaked id cannot
    /// be used as an existence probe (§30.3).
    pub async fn resolve_active(
        &self,
        id: &str,
        actor_user_id: &str,
        actor_tenant: &str,
    ) -> Result<Option<SupportSession>, PlatformError> {
        let row = sqlx::query_as::<_, SupportSession>(
            "SELECT id, actor_user_id, actor_tenant, target_tenant, reason, created_at, \
                    expires_at, revoked_at
             FROM support_sessions \
             WHERE id = $1 AND actor_user_id = $2 AND actor_tenant = $3 \
               AND revoked_at IS NULL AND expires_at > NOW()",
        )
        .bind(id)
        .bind(actor_user_id)
        .bind(actor_tenant)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Windows still usable by `actor_user_id`, newest first (console banner).
    pub async fn list_active(
        &self,
        actor_user_id: &str,
    ) -> Result<Vec<SupportSession>, PlatformError> {
        let rows = sqlx::query_as::<_, SupportSession>(
            "SELECT id, actor_user_id, actor_tenant, target_tenant, reason, created_at, \
                    expires_at, revoked_at
             FROM support_sessions \
             WHERE actor_user_id = $1 AND revoked_at IS NULL AND expires_at > NOW() \
             ORDER BY created_at DESC",
        )
        .bind(actor_user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Close a window owned by `actor_user_id`; `None` when nothing was open
    /// (unknown / already revoked / somebody else's — all the same to the caller).
    /// Returns the row so the caller can audit **which** tenant was closed.
    pub async fn revoke(
        &self,
        id: &str,
        actor_user_id: &str,
    ) -> Result<Option<SupportSession>, PlatformError> {
        let row = sqlx::query_as::<_, SupportSession>(
            "UPDATE support_sessions SET revoked_at = NOW() \
             WHERE id = $1 AND actor_user_id = $2 AND revoked_at IS NULL \
             RETURNING id, actor_user_id, actor_tenant, target_tenant, reason, created_at, \
                       expires_at, revoked_at",
        )
        .bind(id)
        .bind(actor_user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }
}
