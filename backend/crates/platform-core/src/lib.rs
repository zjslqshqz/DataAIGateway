//! platform-core — shared types, errors and configuration for the DataAIGateway platform.
//!
//! This crate is the frozen contract that every other backend crate builds against.
//! Changes here ripple across the whole workspace, so keep the public API stable.

pub mod config;
pub mod documents;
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
pub use documents::{DocsCatalog, PublishedDocTable, PublishedDocs, PublishedTableDoc};
/// Version reported by `gateway_status.build_version` and the startup log.
///
/// Release builds may inject the git tag as `PLATFORM_BUILD_VERSION`; otherwise
/// the crate version (bumped in the release PR) is used, so the value cannot
/// silently stay at an old number once the bump step runs.
pub const BUILD_VERSION: &str = {
    const INJECTED: Option<&'static str> = option_env!("PLATFORM_BUILD_VERSION");
    match INJECTED {
        // 空串（本地未注入 / Docker ARG 默认值）按未设置处理。
        Some(version) => {
            if version.is_empty() {
                env!("CARGO_PKG_VERSION")
            } else {
                version
            }
        }
        None => env!("CARGO_PKG_VERSION"),
    }
};

pub use error::{ErrorCode, PlatformError};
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
