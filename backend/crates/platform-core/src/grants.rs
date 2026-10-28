//! Permission matrix and per-tenant role grants (interfaces v2 §11).
//!
//! [`Permission`] is the named capability surface the admin handlers express
//! their checks with; [`GrantStore::authorize`] is the **single** authorization
//! rule that the gateway and the admin API both call.
//!
//! Backwards compatibility is the load-bearing property here: a tenant with no
//! configured grants must behave *exactly* as before (§BE-08's role matrix). The
//! fallback is per `kind`, and `an_empty_store_reproduces_the_legacy_matrix`
//! pins it down exhaustively.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use arc_swap::ArcSwap;

use crate::error::PlatformError;
use crate::types::{Role, TenantContext};

/// A single capability an endpoint may require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Read data source configuration.
    DatasourceRead,
    /// Create / update / delete data sources.
    DatasourceWrite,
    /// Invoke MCP tools.
    ToolCall,
    /// Query the audit log.
    AuditRead,
    /// Manage platform settings.
    SettingsManage,
    /// Manage users (create / list / change role / delete, §21.1).
    UserManage,
    /// Edit role grants (§21.1).
    RoleManage,
    /// Manage tenants (platform-scoped, §5.4 / §11.1).
    TenantManage,
    /// Execute privileged write statements on a data source (§20).
    DbWrite,
}

impl Permission {
    /// Every permission, for exhaustive checks and tests.
    pub const ALL: [Permission; 9] = [
        Permission::DatasourceRead,
        Permission::DatasourceWrite,
        Permission::ToolCall,
        Permission::AuditRead,
        Permission::SettingsManage,
        Permission::UserManage,
        Permission::RoleManage,
        Permission::TenantManage,
        Permission::DbWrite,
    ];

    /// The stable wire name — also the `operation` grant target (§11.1).
    pub fn as_str(self) -> &'static str {
        match self {
            Permission::DatasourceRead => "datasource:read",
            Permission::DatasourceWrite => "datasource:write",
            Permission::ToolCall => "tool:call",
            Permission::AuditRead => "audit:read",
            Permission::SettingsManage => "settings:manage",
            Permission::UserManage => "user:manage",
            Permission::RoleManage => "role:manage",
            Permission::TenantManage => "tenant:manage",
            Permission::DbWrite => "db:write",
        }
    }

    /// Whether `role` is granted this permission, per the §BE-08 matrix.
    pub fn is_granted(self, role: Role) -> bool {
        match self {
            Permission::DatasourceRead => role.can_read_datasource(),
            Permission::DatasourceWrite => role.can_write_datasource(),
            Permission::ToolCall => role.can_call_tools(),
            Permission::AuditRead => role.can_view_audit(),
            Permission::SettingsManage => role.can_manage_settings(),
            Permission::UserManage => role.can_manage_users(),
            Permission::RoleManage => role.can_manage_roles(),
            Permission::TenantManage => role.can_manage_tenants(),
            Permission::DbWrite => role.can_execute_write(),
        }
    }
}

impl std::fmt::Display for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Permission {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Permission::ALL
            .into_iter()
            .find(|p| p.as_str() == s)
            .ok_or_else(|| PlatformError::Config(format!("unknown permission: `{s}`")))
    }
}

/// What a grant is about. The wire names match the `role_grants.kind` CHECK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrantKind {
    /// One data source id.
    Datasource,
    /// One bare tool name (`execute_query`, …), across data sources.
    Tool,
    /// One `Permission` wire name (`audit:read`, …).
    Operation,
}

impl GrantKind {
    pub const ALL: [GrantKind; 3] = [GrantKind::Datasource, GrantKind::Tool, GrantKind::Operation];

    pub fn as_str(self) -> &'static str {
        match self {
            GrantKind::Datasource => "datasource",
            GrantKind::Tool => "tool",
            GrantKind::Operation => "operation",
        }
    }
}

impl std::fmt::Display for GrantKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GrantKind {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        GrantKind::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| PlatformError::Config(format!("unknown grant kind: `{s}`")))
    }
}

/// One explicit allow/deny for a `(role, kind, target)` cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub kind: GrantKind,
    pub target: String,
    pub allow: bool,
}

impl Grant {
    pub fn new(kind: GrantKind, target: impl Into<String>, allow: bool) -> Self {
        Self {
            kind,
            target: target.into(),
            allow,
        }
    }
}

/// `(kind, target)` → allow.
type CellKey = (GrantKind, String);
/// `role → (kind, target) → allow`.
type RoleCells = HashMap<Role, HashMap<CellKey, bool>>;

/// Immutable snapshot of every configured grant.
#[derive(Debug, Default)]
pub struct GrantTable {
    /// tenant → role → (kind, target) → allow
    entries: HashMap<String, RoleCells>,
}

impl GrantTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, tenant_id: impl Into<String>, role: Role, grant: Grant) {
        self.entries
            .entry(tenant_id.into())
            .or_default()
            .entry(role)
            .or_default()
            .insert((grant.kind, grant.target), grant.allow);
    }

    pub fn get(&self, tenant_id: &str, role: Role, kind: GrantKind, target: &str) -> Option<bool> {
        self.entries
            .get(tenant_id)?
            .get(&role)?
            .get(&(kind, target.to_string()))
            .copied()
    }

    /// Number of configured grants.
    pub fn len(&self) -> usize {
        self.entries
            .values()
            .flat_map(|per_role| per_role.values())
            .map(HashMap::len)
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Shared, atomically swappable grant snapshot. Cheap to clone; resolution takes
/// no lock and never touches the database.
#[derive(Clone)]
pub struct GrantStore {
    table: Arc<ArcSwap<GrantTable>>,
}

impl Default for GrantStore {
    fn default() -> Self {
        Self::new()
    }
}

impl GrantStore {
    pub fn new() -> Self {
        Self {
            table: Arc::new(ArcSwap::from_pointee(GrantTable::new())),
        }
    }

    /// Replace every grant at once (startup load, or after a `PUT`).
    pub fn replace(&self, table: GrantTable) {
        self.table.store(Arc::new(table));
    }

    /// **The** authorization rule (§11).
    ///
    /// An explicit grant always wins — including `allow = false`, which is how a
    /// role is narrowed at a single point. With no grant recorded, the legacy
    /// matrix decides:
    /// * `Datasource` → [`TenantContext::allows_datasource`]
    /// * `Tool` → [`Role::can_call_tools`]
    /// * `Operation` → [`Permission::is_granted`]
    ///
    /// An `Operation` target that names no known permission is denied (authz
    /// fails closed) rather than silently allowed.
    pub fn authorize(&self, ctx: &TenantContext, kind: GrantKind, target: &str) -> bool {
        if let Some(explicit) = self
            .table
            .load()
            .get(&ctx.tenant_id, ctx.role, kind, target)
        {
            return explicit;
        }
        match kind {
            GrantKind::Datasource => ctx.allows_datasource(target),
            GrantKind::Tool => ctx.role.can_call_tools(),
            GrantKind::Operation => Permission::from_str(target)
                .map(|p| p.is_granted(ctx.role))
                .unwrap_or(false),
        }
    }

    /// [`GrantStore::authorize`] for the `operation` kind, without stringly-typed
    /// targets at the call site.
    pub fn authorize_operation(&self, ctx: &TenantContext, permission: Permission) -> bool {
        self.authorize(ctx, GrantKind::Operation, permission.as_str())
    }

    /// Number of configured grants (mainly for tests/diagnostics).
    pub fn configured(&self) -> usize {
        self.table.load().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(role: Role) -> TenantContext {
        TenantContext::new("t1", role)
    }

    #[test]
    fn permission_wire_names_round_trip() {
        for permission in Permission::ALL {
            assert_eq!(
                Permission::from_str(permission.as_str()).unwrap(),
                permission
            );
        }
        assert!(Permission::from_str("audit:write").is_err());

        for kind in GrantKind::ALL {
            assert_eq!(GrantKind::from_str(kind.as_str()).unwrap(), kind);
        }
        assert!(GrantKind::from_str("table").is_err());
    }

    /// The load-bearing test: with nothing configured, the store must reproduce
    /// the pre-existing behaviour for **every** role and permission.
    #[test]
    fn an_empty_store_reproduces_the_legacy_matrix() {
        let store = GrantStore::new();
        assert_eq!(store.configured(), 0);

        for role in [Role::Admin, Role::Operator, Role::Viewer] {
            let ctx = ctx(role);

            for permission in Permission::ALL {
                assert_eq!(
                    store.authorize_operation(&ctx, permission),
                    permission.is_granted(role),
                    "{permission} for {role:?} must keep the legacy answer"
                );
            }

            assert_eq!(
                store.authorize(&ctx, GrantKind::Tool, "execute_query"),
                role.can_call_tools()
            );

            // An empty allow-list means "every data source in the tenant".
            assert!(store.authorize(&ctx, GrantKind::Datasource, "prod-pg"));
        }
    }

    /// `tenant:manage` (§5.4 / §11.1): admin-only in the fallback matrix,
    /// and grantable to other roles through an explicit `operation` grant.
    #[test]
    fn tenant_manage_falls_back_to_admin_only_and_is_grantable() {
        let store = GrantStore::new();

        // No grants recorded: only admin holds it.
        for role in [Role::Admin, Role::Operator, Role::Viewer] {
            let expected = matches!(role, Role::Admin);
            assert_eq!(
                store.authorize_operation(&ctx(role), Permission::TenantManage),
                expected,
                "{role:?} tenant:manage fallback must match the matrix"
            );
        }

        // An explicit allow lifts an operator into the capability.
        let mut table = GrantTable::new();
        table.insert(
            "t1",
            Role::Operator,
            Grant::new(GrantKind::Operation, "tenant:manage", true),
        );
        store.replace(table);
        assert!(store.authorize_operation(&ctx(Role::Operator), Permission::TenantManage));
        // …and a viewer without a record is still out.
        assert!(!store.authorize_operation(&ctx(Role::Viewer), Permission::TenantManage));
    }

    #[test]
    fn an_explicit_deny_narrows_a_single_cell() {
        let store = GrantStore::new();
        let mut table = GrantTable::new();
        table.insert(
            "t1",
            Role::Operator,
            Grant::new(GrantKind::Operation, "audit:read", false),
        );
        store.replace(table);

        let operator = ctx(Role::Operator);
        assert!(!store.authorize_operation(&operator, Permission::AuditRead));
        // Everything else keeps the legacy answer.
        assert!(store.authorize_operation(&operator, Permission::DatasourceWrite));
        assert!(store.authorize_operation(&operator, Permission::ToolCall));
    }

    #[test]
    fn an_explicit_allow_grants_beyond_the_matrix() {
        let store = GrantStore::new();
        let mut table = GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Operation, "settings:manage", true),
        );
        table.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Tool, "execute_query", true),
        );
        store.replace(table);

        let viewer = ctx(Role::Viewer);
        assert!(store.authorize_operation(&viewer, Permission::SettingsManage));
        assert!(store.authorize(&viewer, GrantKind::Tool, "execute_query"));
        // A neighbouring tool still follows the matrix (viewers may call tools).
        assert!(store.authorize(&viewer, GrantKind::Tool, "list_tables"));
    }

    #[test]
    fn grants_are_scoped_by_tenant_and_role() {
        let store = GrantStore::new();
        let mut table = GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Datasource, "prod-pg", false),
        );
        store.replace(table);

        // Same tenant + role: denied.
        assert!(!store.authorize(&ctx(Role::Viewer), GrantKind::Datasource, "prod-pg"));
        // Other role / tenant / target: untouched.
        assert!(store.authorize(&ctx(Role::Operator), GrantKind::Datasource, "prod-pg"));
        let mut other_tenant = ctx(Role::Viewer);
        other_tenant.tenant_id = "t2".into();
        assert!(store.authorize(&other_tenant, GrantKind::Datasource, "prod-pg"));
        assert!(store.authorize(&ctx(Role::Viewer), GrantKind::Datasource, "mysql"));
    }

    #[test]
    fn a_datasource_allow_list_still_applies_without_grants() {
        let store = GrantStore::new();
        let mut scoped = ctx(Role::Viewer);
        scoped.datasource_ids = vec!["mysql".into()];

        assert!(store.authorize(&scoped, GrantKind::Datasource, "mysql"));
        assert!(!store.authorize(&scoped, GrantKind::Datasource, "prod-pg"));
        // Admins ignore the allow-list, exactly as before.
        assert!(store.authorize(&ctx(Role::Admin), GrantKind::Datasource, "prod-pg"));
    }

    #[test]
    fn an_unknown_operation_target_fails_closed() {
        let store = GrantStore::new();
        assert!(!store.authorize(&ctx(Role::Admin), GrantKind::Operation, "not:a:permission"));
    }

    #[test]
    fn replace_is_wholesale() {
        let store = GrantStore::new();
        let mut first = GrantTable::new();
        first.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Tool, "execute_query", false),
        );
        first.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Tool, "sample_data", false),
        );
        store.replace(first);
        assert_eq!(store.configured(), 2);

        let mut second = GrantTable::new();
        second.insert(
            "t1",
            Role::Viewer,
            Grant::new(GrantKind::Tool, "execute_query", true),
        );
        store.replace(second);

        let viewer = ctx(Role::Viewer);
        assert!(store.authorize(&viewer, GrantKind::Tool, "execute_query"));
        assert!(store.authorize(&viewer, GrantKind::Tool, "sample_data"));
        assert_eq!(store.configured(), 1);
    }
}
