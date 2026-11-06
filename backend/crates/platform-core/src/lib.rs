//! platform-core — shared types, errors and configuration for the DataAIGateway platform.
//!
//! This crate is the frozen contract that every other backend crate builds against.
//! Changes here ripple across the whole workspace, so keep the public API stable.

pub mod config;
pub mod error;
pub mod grants;
pub mod hot_reload;
pub mod leadership;
pub mod policy;
pub mod quota;
pub mod time;
pub mod types;

pub use config::{
    AppConfig, AuditConfig, AuthConfig, DatabaseConfig, LoggingConfig, McpConfig, OAuth2Config,
    PlatformConfig, RateLimitConfig, RuntimeConfig, RuntimeRole, ServerConfig, StatsConfig,
};
pub use error::PlatformError;
pub use grants::{Grant, GrantKind, GrantStore, GrantTable, Permission};
pub use hot_reload::HotReloadConfig;
pub use leadership::{always_leader, AlwaysLeader, Leadership};
pub use policy::{daily_quota_allows, PolicyStore, PolicyTable, ToolPolicy};
pub use quota::QuotaSink;
pub use types::{
    ColumnInfo, DataSourceStatus, DatabaseType, ForeignKeyInfo, HealthReport, HealthStatus,
    IndexInfo, QueryResult, Role, SearchResult, TableInfo, TableSchema, TenantContext,
    TruncationReason,
};
