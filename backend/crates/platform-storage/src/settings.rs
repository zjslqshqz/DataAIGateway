//! `settings` table (BE-15) — runtime configuration persisted per tenant.
//!
//! Only keys in [`MANAGED_KEYS`] may be written; [`SettingsRepo::set`] rejects
//! anything else with [`PlatformError::Config`]. Callers that want a 400-style
//! response should pre-check with [`is_managed_key`].
//!
//! Storage only persists. Notifying the hot-reload config / rate-limit
//! middleware of a change is the caller's job (BE-15 / BE-17).

use std::collections::BTreeMap;

use platform_core::PlatformError;
use serde_json::Value;
use sqlx::PgPool;

/// Keys the platform is willing to persist and hot-apply.
pub const MANAGED_KEYS: &[&str] = &[
    "rate_limit.global_qps",
    "rate_limit.per_datasource_qps",
    "audit.enabled",
    "ui.theme",
];

/// Whether `key` is a recognised setting.
pub fn is_managed_key(key: &str) -> bool {
    MANAGED_KEYS.contains(&key)
}

#[derive(Clone)]
pub struct SettingsRepo {
    pool: PgPool,
}

impl SettingsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get(&self, tenant_id: &str, key: &str) -> Result<Option<Value>, PlatformError> {
        let value = sqlx::query_scalar::<_, Value>(
            "SELECT value FROM settings WHERE tenant_id = $1 AND key = $2",
        )
        .bind(tenant_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value)
    }

    /// Upsert a setting. Unknown keys are rejected before touching the DB.
    pub async fn set(
        &self,
        tenant_id: &str,
        key: &str,
        value: &Value,
    ) -> Result<(), PlatformError> {
        if !is_managed_key(key) {
            return Err(PlatformError::Config(format!(
                "unknown setting key: `{key}`"
            )));
        }
        sqlx::query(
            "INSERT INTO settings (tenant_id, key, value) VALUES ($1, $2, $3) \
             ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
        )
        .bind(tenant_id)
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// All managed settings for a tenant, keyed by setting name.
    pub async fn get_all(&self, tenant_id: &str) -> Result<BTreeMap<String, Value>, PlatformError> {
        let rows = sqlx::query_as::<_, (String, Value)>(
            "SELECT key, value FROM settings WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::{is_managed_key, MANAGED_KEYS};

    #[test]
    fn whitelist_accepts_known_keys() {
        assert!(is_managed_key("rate_limit.global_qps"));
        assert!(is_managed_key("audit.enabled"));
    }

    #[test]
    fn whitelist_rejects_unknown_keys() {
        assert!(!is_managed_key("rate_limit.does_not_exist"));
        assert!(!is_managed_key(""));
        assert_eq!(MANAGED_KEYS.len(), 4);
    }
}
