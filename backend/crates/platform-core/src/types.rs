//! Domain types shared across crates.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::PlatformError;

/// Database engines that can be registered as proxied data sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseType {
    Postgres,
    Mysql,
    Sqlite,
}

impl DatabaseType {
    pub fn as_str(&self) -> &'static str {
        match self {
            DatabaseType::Postgres => "postgres",
            DatabaseType::Mysql => "mysql",
            DatabaseType::Sqlite => "sqlite",
        }
    }
}

impl fmt::Display for DatabaseType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DatabaseType {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Ok(DatabaseType::Postgres),
            "mysql" | "mariadb" => Ok(DatabaseType::Mysql),
            "sqlite" | "sqlite3" => Ok(DatabaseType::Sqlite),
            other => Err(PlatformError::Config(format!(
                "unknown database type: `{other}`"
            ))),
        }
    }
}

/// Lifecycle state of a registered data source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataSourceStatus {
    #[default]
    Enabled,
    Disabled,
    Error,
}

impl DataSourceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DataSourceStatus::Enabled => "enabled",
            DataSourceStatus::Disabled => "disabled",
            DataSourceStatus::Error => "error",
        }
    }
}

impl fmt::Display for DataSourceStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DataSourceStatus {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "enabled" => Ok(DataSourceStatus::Enabled),
            "disabled" => Ok(DataSourceStatus::Disabled),
            "error" => Ok(DataSourceStatus::Error),
            other => Err(PlatformError::Config(format!(
                "unknown data source status: `{other}`"
            ))),
        }
    }
}

/// RBAC role. Permission matrix mirrors the spec (§BE-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Operator,
    #[default]
    Viewer,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Operator => "operator",
            Role::Viewer => "viewer",
        }
    }

    // Permission matrix (§BE-08).
    pub fn can_read_datasource(&self) -> bool {
        true
    }
    pub fn can_write_datasource(&self) -> bool {
        matches!(self, Role::Admin | Role::Operator)
    }
    pub fn can_call_tools(&self) -> bool {
        true
    }
    pub fn can_view_audit(&self) -> bool {
        matches!(self, Role::Admin | Role::Operator)
    }
    pub fn can_manage_settings(&self) -> bool {
        matches!(self, Role::Admin)
    }
    /// Manage users (§21.1): admin-only fallback, like settings.
    pub fn can_manage_users(&self) -> bool {
        matches!(self, Role::Admin)
    }
    /// Edit role grants (§21.1): admin-only fallback, like settings.
    pub fn can_manage_roles(&self) -> bool {
        matches!(self, Role::Admin)
    }
    /// Execute privileged write statements (§20). Admin only: this is the one
    /// capability that escapes the platform's read-only guarantee, so it can
    /// never come from a role — only an explicit `operation` grant extends it.
    pub fn can_execute_write(&self) -> bool {
        matches!(self, Role::Admin)
    }
    pub fn can_manage_tenants(&self) -> bool {
        matches!(self, Role::Admin)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "admin" => Ok(Role::Admin),
            "operator" => Ok(Role::Operator),
            "viewer" => Ok(Role::Viewer),
            other => Err(PlatformError::Config(format!("unknown role: `{other}`"))),
        }
    }
}

/// Result of a data source health probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Healthy,
    Unhealthy,
}

/// Rich health report returned by `DataSourceRegistry::health_check`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthReport {
    pub status: HealthStatus,
    /// Round-trip latency of the probe in milliseconds (present when reachable).
    pub latency_ms: Option<u64>,
    /// Error message when `status == Unhealthy`.
    pub error: Option<String>,
    pub checked_at: chrono::DateTime<chrono::Utc>,
    /// §48: best-effort server version for display; `None` when unavailable.
    #[serde(default)]
    pub server_version: Option<String>,
}

impl HealthReport {
    pub fn healthy(latency_ms: u64) -> Self {
        Self {
            status: HealthStatus::Healthy,
            latency_ms: Some(latency_ms),
            error: None,
            checked_at: chrono::Utc::now(),
            server_version: None,
        }
    }

    pub fn unhealthy(error: impl Into<String>) -> Self {
        Self {
            status: HealthStatus::Unhealthy,
            latency_ms: None,
            error: Some(error.into()),
            checked_at: chrono::Utc::now(),
            server_version: None,
        }
    }

    /// §48: attach the detected server version (informational only).
    pub fn with_server_version(mut self, version: Option<String>) -> Self {
        self.server_version = version;
        self
    }
}

/// Why a read stopped early (interfaces.md §19.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TruncationReason {
    /// The row cap was reached and the stream had another row.
    RowLimit,
    /// The serialized byte budget was exhausted.
    ByteBudget,
}

/// Result of a read-only query. Rows are JSON values so any dialect can be represented.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    /// Number of rows actually returned (after truncation).
    pub row_count: usize,
    /// True when the result was truncated by the row/byte limit.
    pub truncated: bool,
    /// Present when truncated is true; which limit fired first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<TruncationReason>,
    /// Largest single row attempted in this read (serialized bytes), including
    /// the row that did not fit. Present when a byte budget was hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub largest_row_bytes: Option<usize>,
    pub duration_ms: u64,
}

impl QueryResult {
    pub fn empty(duration_ms: u64) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            row_count: 0,
            truncated: false,
            truncation_reason: None,
            largest_row_bytes: None,
            duration_ms,
        }
    }
}

/// A table (or view) exposed by a data source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableInfo {
    pub schema: Option<String>,
    pub name: String,
    /// e.g. `BASE TABLE`, `VIEW`.
    pub table_type: Option<String>,
}

/// A single column of a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary_key: bool,
    /// Column comment, when the engine exposes one (SQLite has none, so this is
    /// `None`). Added by interfaces v2 §15.2; optional for backward compatibility.
    #[serde(default)]
    pub comment: Option<String>,
}

/// An index defined on a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

/// A foreign-key constraint on a table (interfaces v2 §15.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    /// Constraint name, when the engine names it (SQLite does not, so `None`).
    #[serde(default)]
    pub name: Option<String>,
    /// Local (referencing) columns, in constraint order.
    pub columns: Vec<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
}

/// Full structure of a table (columns + indexes + foreign keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    /// Foreign keys; empty when the engine exposes none (§15.2).
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKeyInfo>,
    /// **Estimated** row count (PG `reltuples` / MySQL `TABLE_ROWS`); `None`
    /// when the engine cannot estimate it (§15.2).
    #[serde(default)]
    pub estimated_rows: Option<i64>,
}

/// One hit returned by `search_schema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub schema: Option<String>,
    pub table: String,
    /// Set when the match was a column name rather than a table name.
    pub column: Option<String>,
    /// `table` or `column`.
    pub match_type: String,
}

/// Authenticated caller context, injected by the auth middleware chain and
/// consumed by the router / admin API. Deliberately independent of the concrete
/// auth mechanism (JWT / API Key / OAuth2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantContext {
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub role: Role,
    /// Data sources this principal may access. Empty means "all data sources in the tenant".
    pub datasource_ids: Vec<String>,
}

impl TenantContext {
    pub fn new(tenant_id: impl Into<String>, role: Role) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            user_id: None,
            role,
            datasource_ids: Vec::new(),
        }
    }

    /// Whether this principal may access the given data source.
    ///
    /// An empty allow-list means **every data source in this tenant** — the
    /// tenant boundary itself is enforced earlier, in the data plane (§18.1),
    /// so this predicate is a *within-tenant* narrowing rule only.
    pub fn allows_datasource(&self, datasource_id: &str) -> bool {
        self.role == Role::Admin
            || self.datasource_ids.is_empty()
            || self.datasource_ids.iter().any(|id| id == datasource_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_type_roundtrip() {
        assert_eq!(
            DatabaseType::from_str("postgres").unwrap(),
            DatabaseType::Postgres
        );
        assert_eq!(
            DatabaseType::from_str("MySQL").unwrap(),
            DatabaseType::Mysql
        );
        assert_eq!(DatabaseType::Sqlite.as_str(), "sqlite");
        assert!(DatabaseType::from_str("oracle").is_err());
    }

    #[test]
    fn role_permission_matrix() {
        assert!(Role::Admin.can_write_datasource());
        assert!(Role::Operator.can_write_datasource());
        assert!(!Role::Viewer.can_write_datasource());
        assert!(Role::Operator.can_view_audit());
        assert!(!Role::Viewer.can_view_audit());
        assert!(Role::Admin.can_manage_settings());
        assert!(!Role::Operator.can_manage_settings());
        assert!(Role::Admin.can_manage_tenants());
        assert!(!Role::Operator.can_manage_tenants());
        assert!(!Role::Viewer.can_manage_tenants());
    }

    #[test]
    fn tenant_context_scoping() {
        let mut ctx = TenantContext::new("t1", Role::Viewer);
        assert!(ctx.allows_datasource("anything")); // empty == all
        ctx.datasource_ids = vec!["ds-a".into()];
        assert!(ctx.allows_datasource("ds-a"));
        assert!(!ctx.allows_datasource("ds-b"));

        let admin = TenantContext::new("t1", Role::Admin);
        assert!(admin.allows_datasource("ds-b"));
    }
}
