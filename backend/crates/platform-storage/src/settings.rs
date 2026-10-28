//! `settings` table (BE-15) — runtime configuration persisted per tenant.
//!
//! Only keys in [`MANAGED_KEYS`] may be written; [`SettingsRepo::set`] rejects
//! anything else with [`PlatformError::Config`]. Callers that want a 400-style
//! response should pre-check with [`is_managed_key`].
//!
//! BE3 (`interfaces.md` §17.1 / §5.1, 2026-10-17 冻结) adds a **prefix mode**:
//! `audit.retention_days.<tenant_id>` keys carry a per-tenant audit-retention
//! override. [`is_managed_key`] accepts them when the tenant suffix is
//! lexically valid ([`is_valid_tenant_id`]); the explicit [`MANAGED_KEYS`]
//! list itself stays at the four global keys, and the retention loop discovers
//! overrides through [`SettingsRepo::tenants_with_retention_override`].
//!
//! Storage only persists. Notifying the hot-reload config / rate-limit
//! middleware of a change is the caller's job (BE-15 / BE-17).

use std::collections::BTreeMap;

use platform_core::PlatformError;
use serde_json::Value;
use sqlx::PgPool;
use tracing::debug;

/// Keys the platform is willing to persist and hot-apply.
///
/// BE3 note: per-tenant audit-retention overrides
/// (`audit.retention_days.<tenant_id>`) are deliberately **not** listed here —
/// [`is_managed_key`] accepts them through the [`RETENTION_OVERRIDE_PREFIX`]
/// prefix pattern instead, so this list stays a fixed set of global keys
/// (`interfaces.md` §5.1, BE3 2026-10-17 冻结).
pub const MANAGED_KEYS: &[&str] = &[
    "rate_limit.global_qps",
    "rate_limit.per_datasource_qps",
    "audit.enabled",
    "ui.theme",
];

/// Key prefix for per-tenant audit-retention overrides (BE3, `interfaces.md`
/// §17.1): a full override key is `audit.retention_days.<tenant_id>`.
pub const RETENTION_OVERRIDE_PREFIX: &str = "audit.retention_days.";

/// Tenant-id lexical rule for override keys: `[A-Za-z0-9_-]{1,64}`, the same
/// rule as §5.4 tenant ids.
///
/// This mirrors `platform_admin::dto::is_valid_tenant_id`. `platform-storage`
/// cannot depend on `platform-admin` (that crate depends on storage, not the
/// other way round), so the rule is restated here — keep the two in sync.
pub fn is_valid_tenant_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The tenant an override key targets, or `None` when `key` is not a
/// well-formed `audit.retention_days.<tenant_id>` key (wrong prefix, empty or
/// lexically invalid tenant id).
pub fn retention_override_tenant(key: &str) -> Option<&str> {
    key.strip_prefix(RETENTION_OVERRIDE_PREFIX)
        .filter(|tenant| is_valid_tenant_id(tenant))
}

/// Whether `key` is a recognised setting: one of the four explicit
/// [`MANAGED_KEYS`], or a BE3 per-tenant retention override whose tenant
/// suffix is lexically valid.
pub fn is_managed_key(key: &str) -> bool {
    MANAGED_KEYS.contains(&key) || retention_override_tenant(key).is_some()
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

    /// Remove one managed setting (A1 rollback: a key that did not exist
    /// before the change is deleted rather than set to `null`).
    pub async fn delete(&self, tenant_id: &str, key: &str) -> Result<bool, PlatformError> {
        if !is_managed_key(key) {
            return Err(PlatformError::Config(format!(
                "unknown setting key: `{key}`"
            )));
        }
        let result = sqlx::query("DELETE FROM settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant_id)
            .bind(key)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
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

    /// Tenants that currently carry a per-tenant audit-retention override
    /// (`audit.retention_days.<tenant_id>`), sorted and deduplicated (BE3,
    /// `interfaces.md` §17.3). Backs the retention loop's per-tenant passes.
    ///
    /// The override row is expected to live under the tenant it names — that
    /// is what the admin API's per-tenant settings scope produces.
    ///
    /// The `LIKE` prefilter only guarantees the *shape* of the prefix: `_` in
    /// the pattern is a single-character wildcard, and the key tail could in
    /// principle hold anything. Every row is therefore re-validated with
    /// [`retention_override_tenant`] and malformed keys are skipped — a
    /// `debug!` line, never an error, since one bad row must not stop the
    /// other tenants' retention from running.
    pub async fn tenants_with_retention_override(&self) -> Result<Vec<String>, PlatformError> {
        let keys = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT key FROM settings WHERE key LIKE 'audit.retention_days.%'",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut tenants: Vec<String> = keys
            .iter()
            .filter_map(|key| match retention_override_tenant(key) {
                Some(tenant) => Some(tenant.to_owned()),
                None => {
                    debug!(key, "skipping malformed audit retention override key");
                    None
                }
            })
            .collect();
        tenants.sort();
        tenants.dedup();
        Ok(tenants)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_accepts_known_keys() {
        assert!(is_managed_key("rate_limit.global_qps"));
        assert!(is_managed_key("audit.enabled"));
    }

    #[test]
    fn whitelist_accepts_retention_override_prefix() {
        assert!(is_managed_key("audit.retention_days.acme"));
        assert!(is_managed_key("audit.retention_days.tenant-01_x"));
        // 64 characters is the documented maximum tenant-id length.
        let longest = format!("audit.retention_days.{}", "a".repeat(64));
        assert!(is_managed_key(&longest));
    }

    #[test]
    fn whitelist_rejects_unknown_keys() {
        assert!(!is_managed_key("rate_limit.does_not_exist"));
        assert!(!is_managed_key(""));
        // The explicit list stays at four global keys; BE3 lives in the prefix
        // pattern, not in this array.
        assert_eq!(MANAGED_KEYS.len(), 4);
    }

    #[test]
    fn whitelist_rejects_malformed_retention_overrides() {
        // Empty tenant id.
        assert!(!is_managed_key("audit.retention_days."));
        // Illegal characters in the tenant id.
        assert!(!is_managed_key("audit.retention_days.a/b"));
        assert!(!is_managed_key("audit.retention_days.a b"));
        // Longer than the 64-character maximum.
        let too_long = format!("audit.retention_days.{}", "a".repeat(65));
        assert!(!is_managed_key(&too_long));
        // Missing the trailing dot: this is the global config key, not an
        // override, and it is not part of MANAGED_KEYS either.
        assert!(!is_managed_key("audit.retention_days"));
        // A dotted suffix is still one (invalid) tenant id, not a second level.
        assert!(!is_managed_key("audit.retention_days.acme.extra"));
        // Lookalike keys that a `LIKE` prefilter could over-match.
        assert!(!is_managed_key("audit.retentionXdays.acme"));
    }

    #[test]
    fn retention_override_tenant_extracts_the_suffix() {
        assert_eq!(
            retention_override_tenant("audit.retention_days.acme"),
            Some("acme")
        );
        assert_eq!(retention_override_tenant("audit.enabled"), None);
        assert_eq!(retention_override_tenant("audit.retention_days."), None);
        assert_eq!(retention_override_tenant("audit.retention_days"), None);
    }

    #[test]
    fn valid_tenant_id_follows_the_documented_lexical_rule() {
        assert!(is_valid_tenant_id("acme"));
        assert!(is_valid_tenant_id("a-b_C9"));
        assert!(is_valid_tenant_id(&"x".repeat(64)));
        assert!(!is_valid_tenant_id(""));
        assert!(!is_valid_tenant_id("has space"));
        assert!(!is_valid_tenant_id("slash/"));
        assert!(!is_valid_tenant_id(&"x".repeat(65)));
    }
}
