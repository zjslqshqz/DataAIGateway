//! Data source specification passed to [`crate::DataSourceRegistry::register_from_spec`].

use platform_core::{DatabaseType, PlatformError};
use serde::{Deserialize, Serialize};

use crate::credential::CredentialRef;

/// Connection pool tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolConfig {
    pub max_connections: u32,
    pub acquire_timeout_secs: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections: 10,
            acquire_timeout_secs: 5,
        }
    }
}

/// Everything needed to open a pool and build an adapter for one data source.
#[derive(Debug, Clone)]
pub struct DataSourceSpec {
    pub id: String,
    pub name: String,
    pub db_type: DatabaseType,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: Option<String>,
    pub credential_ref: CredentialRef,
    pub pool: PoolConfig,
    pub readonly: bool,
    pub allowed_schemas: Vec<String>,
    pub statement_timeout_secs: u64,
}

impl DataSourceSpec {
    /// Build a spec with sensible defaults; `credential_ref` must be supplied.
    pub fn new(
        id: impl Into<String>,
        db_type: DatabaseType,
        credential_ref: CredentialRef,
    ) -> Self {
        Self {
            id: id.into(),
            name: String::new(),
            db_type,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref,
            pool: PoolConfig::default(),
            readonly: true,
            allowed_schemas: Vec::new(),
            statement_timeout_secs: 15,
        }
    }

    /// Whether `schema` is permitted by the allow-list. An empty list allows all.
    pub fn allows_schema(&self, schema: &str) -> bool {
        self.allowed_schemas.is_empty() || self.allowed_schemas.iter().any(|s| s == schema)
    }

    pub(crate) fn validate(&self) -> Result<(), PlatformError> {
        if self.id.trim().is_empty() {
            return Err(PlatformError::Config(
                "data source id must not be empty".into(),
            ));
        }
        match self.db_type {
            DatabaseType::Sqlite => {
                if self.database.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(PlatformError::Config(format!(
                        "sqlite data source `{}` requires `database` (a file path)",
                        self.id
                    )));
                }
            }
            _ => {
                if self.host.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(PlatformError::Config(format!(
                        "{} data source `{}` requires `host`",
                        self.db_type, self.id
                    )));
                }
            }
        }
        if self.pool.max_connections == 0 {
            return Err(PlatformError::Config(format!(
                "data source `{}` max_connections must be > 0",
                self.id
            )));
        }
        Ok(())
    }
}
