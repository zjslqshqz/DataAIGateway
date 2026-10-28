//! Per-tool governance policies (interfaces v2 §10).
//!
//! One [`ToolPolicy`] per `(tenant, data source, bare tool name)`. A missing
//! entry means "no override": the tool keeps its global defaults, so an
//! unconfigured tool behaves exactly as before.
//!
//! Resolution lives here on purpose — the gateway, the MCP server and the admin
//! API all call the same [`PolicyStore::resolve`], so the effective policy can
//! never differ between the surface that lists tools and the one that runs them
//! (the "判定单一来源" rule of §11, applied to policies).

use std::collections::HashMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};

/// Overrides applied on top of the global `config.mcp.*` defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPolicy {
    /// `false` hides the tool from `tools/list` and rejects direct calls (404).
    pub enabled: bool,
    pub max_rows: Option<usize>,
    pub max_bytes: Option<u64>,
    pub timeout_secs: Option<u64>,
    /// When set, a call must carry `{"confirm": true}` (else HTTP 409).
    pub confirm_required: bool,
    /// Per-tool QPS ceiling. `None` (or `0`) means "no per-tool limit".
    pub qps: Option<u32>,
    /// Per-tool daily call budget, counted per `(tenant, data source, tool)`
    /// across one UTC calendar day. `None` means "no daily limit".
    pub daily_quota: Option<u64>,
}

impl Default for ToolPolicy {
    /// The permissive default: enabled, no overrides, no confirmation.
    fn default() -> Self {
        Self {
            enabled: true,
            max_rows: None,
            max_bytes: None,
            timeout_secs: None,
            confirm_required: false,
            qps: None,
            daily_quota: None,
        }
    }
}

impl ToolPolicy {
    /// Effective row limit — the policy wins over the global default.
    pub fn rows_limit(&self, global: usize) -> usize {
        self.max_rows.unwrap_or(global)
    }

    /// Effective byte budget — the policy wins over the global default.
    pub fn bytes_limit(&self, global: usize) -> usize {
        self.max_bytes.map(|v| v as usize).unwrap_or(global)
    }

    /// Effective statement timeout — the policy wins over the global default.
    pub fn timeout_secs_or(&self, global: u64) -> u64 {
        self.timeout_secs.unwrap_or(global)
    }
}

/// Whether a call is still within its daily budget (interfaces v2 §10.2).
///
/// `used` is the number of calls already counted for the current UTC day.
/// `None` = no limit. The rule is "先校验后自增": a call is refused once the
/// day's count has already reached the limit, so the `limit`-th call is allowed
/// and the next one is not.
pub fn daily_quota_allows(limit: Option<u64>, used: u64) -> bool {
    match limit {
        Some(limit) => used < limit,
        None => true,
    }
}

/// Immutable snapshot of every configured policy.
///
/// Nested maps keep `get` allocation-free: it runs once per tool on every
/// `tools/list`, so a composed key string was not worth the convenience.
#[derive(Debug, Default)]
pub struct PolicyTable {
    by_tenant: HashMap<String, HashMap<String, HashMap<String, ToolPolicy>>>,
}

impl PolicyTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace one entry.
    pub fn insert(
        &mut self,
        tenant_id: impl Into<String>,
        datasource_id: impl Into<String>,
        tool_name: impl Into<String>,
        policy: ToolPolicy,
    ) {
        self.by_tenant
            .entry(tenant_id.into())
            .or_default()
            .entry(datasource_id.into())
            .or_default()
            .insert(tool_name.into(), policy);
    }

    pub fn get(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        tool_name: &str,
    ) -> Option<&ToolPolicy> {
        self.by_tenant
            .get(tenant_id)?
            .get(datasource_id)?
            .get(tool_name)
    }

    /// Total number of configured policies.
    pub fn len(&self) -> usize {
        self.by_tenant
            .values()
            .flat_map(|per_ds| per_ds.values())
            .map(HashMap::len)
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Shared, atomically swappable policy snapshot. Cheap to clone and safe to
/// read on every request (no lock, no database round trip).
#[derive(Clone)]
pub struct PolicyStore {
    table: Arc<ArcSwap<PolicyTable>>,
}

impl Default for PolicyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyStore {
    pub fn new() -> Self {
        Self {
            table: Arc::new(ArcSwap::from_pointee(PolicyTable::new())),
        }
    }

    /// Replace every policy at once (startup load, or after a `PUT`).
    pub fn replace(&self, table: PolicyTable) {
        self.table.store(Arc::new(table));
    }

    /// Effective policy for one tool; [`ToolPolicy::default`] when unconfigured.
    pub fn resolve(&self, tenant_id: &str, datasource_id: &str, tool_name: &str) -> ToolPolicy {
        self.table
            .load()
            .get(tenant_id, datasource_id, tool_name)
            .copied()
            .unwrap_or_default()
    }

    /// Whether an explicit policy exists. The privileged write tool is hidden
    /// unless one does (interfaces.md §20.1, the one exception to §10).
    pub fn is_configured(&self, tenant_id: &str, datasource_id: &str, tool_name: &str) -> bool {
        self.table
            .load()
            .get(tenant_id, datasource_id, tool_name)
            .is_some()
    }

    /// Whether a tool may be listed/called. Unconfigured tools are enabled.
    pub fn is_enabled(&self, tenant_id: &str, datasource_id: &str, tool_name: &str) -> bool {
        self.resolve(tenant_id, datasource_id, tool_name).enabled
    }

    /// Number of configured policies (mainly for tests/diagnostics).
    pub fn configured(&self) -> usize {
        self.table.load().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(qps: u32) -> ToolPolicy {
        ToolPolicy {
            qps: Some(qps),
            ..ToolPolicy::default()
        }
    }

    #[test]
    fn unconfigured_tool_resolves_to_the_permissive_default() {
        let store = PolicyStore::new();
        let p = store.resolve("t1", "prod-pg", "list_tables");
        assert_eq!(p, ToolPolicy::default());
        assert!(p.enabled);
        assert!(store.is_enabled("t1", "prod-pg", "list_tables"));
        assert_eq!(store.configured(), 0);
    }

    #[test]
    fn configured_policy_wins_and_is_scoped() {
        let store = PolicyStore::new();
        let mut table = PolicyTable::new();
        table.insert("t1", "prod-pg", "execute_query", policy(5));
        store.replace(table);

        assert_eq!(store.resolve("t1", "prod-pg", "execute_query").qps, Some(5));
        // Different tenant / data source / tool are untouched.
        assert_eq!(store.resolve("t2", "prod-pg", "execute_query").qps, None);
        assert_eq!(store.resolve("t1", "mysql", "execute_query").qps, None);
        assert_eq!(store.resolve("t1", "prod-pg", "list_tables").qps, None);
        assert_eq!(store.configured(), 1);
    }

    #[test]
    fn disabled_tool_reports_disabled() {
        let store = PolicyStore::new();
        let mut table = PolicyTable::new();
        table.insert(
            "t1",
            "prod-pg",
            "execute_query",
            ToolPolicy {
                enabled: false,
                ..ToolPolicy::default()
            },
        );
        store.replace(table);

        assert!(!store.is_enabled("t1", "prod-pg", "execute_query"));
        assert!(store.is_enabled("t1", "prod-pg", "list_tables"));
    }

    #[test]
    fn replace_is_wholesale_and_drops_absent_entries() {
        let store = PolicyStore::new();
        let mut first = PolicyTable::new();
        first.insert("t1", "prod-pg", "list_tables", policy(1));
        first.insert("t1", "prod-pg", "execute_query", policy(2));
        store.replace(first);
        assert_eq!(store.configured(), 2);

        let mut second = PolicyTable::new();
        second.insert("t1", "prod-pg", "list_tables", policy(9));
        store.replace(second);

        assert_eq!(store.resolve("t1", "prod-pg", "list_tables").qps, Some(9));
        assert_eq!(store.resolve("t1", "prod-pg", "execute_query").qps, None);
        assert_eq!(store.configured(), 1);
    }

    #[test]
    fn overrides_fall_back_to_the_global_defaults() {
        let p = ToolPolicy::default();
        assert_eq!(p.rows_limit(1000), 1000);
        assert_eq!(p.bytes_limit(5 * 1024 * 1024), 5 * 1024 * 1024);
        assert_eq!(p.timeout_secs_or(15), 15);

        let strict = ToolPolicy {
            max_rows: Some(50),
            max_bytes: Some(1024),
            timeout_secs: Some(3),
            ..ToolPolicy::default()
        };
        assert_eq!(strict.rows_limit(1000), 50);
        assert_eq!(strict.bytes_limit(5 * 1024 * 1024), 1024);
        assert_eq!(strict.timeout_secs_or(15), 3);
    }

    #[test]
    fn daily_quota_defaults_to_none_and_resolves_per_scope() {
        assert_eq!(ToolPolicy::default().daily_quota, None);

        let store = PolicyStore::new();
        let mut table = PolicyTable::new();
        table.insert(
            "t1",
            "prod-pg",
            "execute_query",
            ToolPolicy {
                daily_quota: Some(100),
                ..ToolPolicy::default()
            },
        );
        store.replace(table);

        assert_eq!(
            store.resolve("t1", "prod-pg", "execute_query").daily_quota,
            Some(100)
        );
        // Other scopes keep the permissive default (no daily limit).
        assert_eq!(
            store.resolve("t1", "prod-pg", "list_tables").daily_quota,
            None
        );
        assert_eq!(
            store.resolve("t2", "prod-pg", "execute_query").daily_quota,
            None
        );
    }

    #[test]
    fn daily_quota_allows_until_the_limit_is_reached() {
        // No limit → always allowed, even with a large count.
        assert!(daily_quota_allows(None, 10_000));
        // The `limit`-th call is allowed; the next one is refused.
        assert!(daily_quota_allows(Some(3), 0));
        assert!(daily_quota_allows(Some(3), 2));
        assert!(!daily_quota_allows(Some(3), 3));
        assert!(!daily_quota_allows(Some(3), 4));
    }
}
