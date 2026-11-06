//! `api_keys` table CRUD (BE-09) — backing the API Key auth method (BE-13).
//!
//! Raw keys are shown exactly once (at creation) and never stored. Only the
//! SHA-256 hex digest is persisted, so [`hash_api_key`] is the single source of
//! truth for the hash format: `platform-gateway` must hash the incoming
//! `X-API-Key` header through this same function before calling
//! [`ApiKeyRepo::verify`].

use chrono::{DateTime, Utc};
use platform_core::{PlatformError, Role};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::types::Json;
use sqlx::PgPool;

/// SHA-256 hex digest of a raw API key. Lowercase, 64 chars.
pub fn hash_api_key(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// An API key record. The hash itself is not exposed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub role: Role,
    pub datasource_ids: Vec<String>,
    pub enabled: bool,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// Hard expiry (§38); `None` = never expires.
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ApiKeyRow {
    id: String,
    tenant_id: String,
    name: String,
    role: String,
    datasource_ids: Json<Vec<String>>,
    enabled: bool,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl ApiKeyRow {
    fn into_key(self) -> Result<ApiKey, PlatformError> {
        Ok(ApiKey {
            id: self.id,
            tenant_id: self.tenant_id,
            name: self.name,
            role: self.role.parse()?,
            datasource_ids: self.datasource_ids.0,
            enabled: self.enabled,
            revoked_at: self.revoked_at,
            last_used_at: self.last_used_at,
            expires_at: self.expires_at,
            created_at: self.created_at,
        })
    }
}

const COLUMNS: &str = "id, tenant_id, name, role, datasource_ids, enabled, \
     revoked_at, last_used_at, expires_at, created_at";

/// Payload for [`ApiKeyRepo::create`].
#[derive(Debug, Clone)]
pub struct NewApiKey {
    pub tenant_id: String,
    pub name: String,
    pub role: Role,
    /// Empty means "all data sources in the tenant" (see `TenantContext`).
    pub datasource_ids: Vec<String>,
    /// `None` = never expires (§38).
    pub expires_at: Option<DateTime<Utc>>,
}

/// Result of [`ApiKeyRepo::create`]: the persisted record plus the raw key.
/// The caller must return `raw_key` to the user now — it cannot be recovered.
#[derive(Debug, Clone)]
pub struct NewApiKeyResult {
    pub key: ApiKey,
    pub raw_key: String,
}

#[derive(Clone)]
pub struct ApiKeyRepo {
    pool: PgPool,
}

impl ApiKeyRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a key. Returns the record and a freshly generated raw key.
    pub async fn create(&self, new: NewApiKey) -> Result<NewApiKeyResult, PlatformError> {
        let id = uuid::Uuid::new_v4().to_string();
        let raw_key = format!("pk_{}", uuid::Uuid::new_v4().simple());
        let key_hash = hash_api_key(&raw_key);

        let row = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO api_keys (id, tenant_id, name, key_hash, role, datasource_ids, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {COLUMNS}"
        )))
        .bind(&id)
        .bind(&new.tenant_id)
        .bind(&new.name)
        .bind(&key_hash)
        .bind(new.role.as_str())
        .bind(Json(&new.datasource_ids))
        .bind(new.expires_at)
        .fetch_one(&self.pool)
        .await?;

        Ok(NewApiKeyResult {
            key: row.into_key()?,
            raw_key,
        })
    }

    /// Apply an owner-supplied patch to a live key (never touches `key_hash`).
    /// Returns `None` when the key is unknown, cross-tenant or revoked.
    pub async fn update_in_tenant(
        &self,
        tenant_id: &str,
        id: &str,
        name: &str,
        role: Role,
        datasource_ids: &[String],
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<Option<ApiKey>, PlatformError> {
        let row = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "UPDATE api_keys SET name = $3, role = $4, datasource_ids = $5, expires_at = $6 \
             WHERE tenant_id = $1 AND id = $2 AND revoked_at IS NULL \
             RETURNING {COLUMNS}"
        )))
        .bind(tenant_id)
        .bind(id)
        .bind(name)
        .bind(role.as_str())
        .bind(Json(datasource_ids.to_vec()))
        .bind(expires_at)
        .fetch_optional(&self.pool)
        .await?;
        row.map(ApiKeyRow::into_key).transpose()
    }

    /// Replace the secret in place (§38.2). The old plaintext stops working on
    /// the next request; returns `None` for unknown / cross-tenant / revoked.
    pub async fn rotate_in_tenant(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<NewApiKeyResult>, PlatformError> {
        let raw_key = format!("pk_{}", uuid::Uuid::new_v4().simple());
        let key_hash = hash_api_key(&raw_key);
        let row = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "UPDATE api_keys SET key_hash = $3 WHERE tenant_id = $1 AND id = $2 \
             AND enabled AND revoked_at IS NULL RETURNING {COLUMNS}"
        )))
        .bind(tenant_id)
        .bind(id)
        .bind(&key_hash)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(Some(NewApiKeyResult {
                key: row.into_key()?,
                raw_key,
            })),
            None => Ok(None),
        }
    }

    /// Verify a raw key: hash it, look up an enabled, non-revoked, non-expired
    /// record, and stamp `last_used_at`. Returns `None` when the key is
    /// unknown / revoked / expired (§38).
    pub async fn verify(&self, raw_key: &str) -> Result<Option<ApiKey>, PlatformError> {
        let key_hash = hash_api_key(raw_key);
        let row = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "UPDATE api_keys SET last_used_at = NOW() \
             WHERE key_hash = $1 AND enabled AND revoked_at IS NULL \
               AND (expires_at IS NULL OR expires_at > NOW()) \
             RETURNING {COLUMNS}"
        )))
        .bind(&key_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.map(ApiKeyRow::into_key).transpose()
    }

    pub async fn revoke(&self, id: &str) -> Result<bool, PlatformError> {
        let res = sqlx::query(
            "UPDATE api_keys SET enabled = FALSE, revoked_at = NOW() \
             WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Revoke a key **owned by `tenant_id`**. Idempotent: an already-revoked
    /// key still reports `true`, so the API answers `204`; only an unknown or
    /// cross-tenant id is `false` (`404` at the API layer, §18.2).
    pub async fn revoke_in_tenant(&self, tenant_id: &str, id: &str) -> Result<bool, PlatformError> {
        let res = sqlx::query(
            "UPDATE api_keys SET enabled = FALSE, revoked_at = COALESCE(revoked_at, NOW()) \
             WHERE id = $1 AND tenant_id = $2",
        )
        .bind(id)
        .bind(tenant_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// One key **owned by `tenant_id`** (§18.2: a cross-tenant id is a 404).
    pub async fn get_in_tenant(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<ApiKey>, PlatformError> {
        let row = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM api_keys WHERE tenant_id = $1 AND id = $2"
        )))
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(ApiKeyRow::into_key).transpose()
    }

    pub async fn list_by_tenant(&self, tenant_id: &str) -> Result<Vec<ApiKey>, PlatformError> {
        let rows = sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM api_keys WHERE tenant_id = $1 ORDER BY created_at DESC"
        )))
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(ApiKeyRow::into_key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::hash_api_key;

    #[test]
    fn hash_is_lowercase_hex_sha256() {
        let h = hash_api_key("secret");
        assert_eq!(h.len(), 64);
        assert!(h
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // Known SHA-256("secret").
        assert_eq!(
            h,
            "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b"
        );
    }

    #[test]
    fn hash_is_deterministic_and_distinct() {
        assert_eq!(hash_api_key("a"), hash_api_key("a"));
        assert_ne!(hash_api_key("a"), hash_api_key("b"));
    }
}
