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
    /// Owning tenant. Load-bearing: the MCP data plane refuses to serve a
    /// handle whose tenant differs from the caller's (interfaces §18.1).
    pub tenant_id: String,
    pub name: String,
    pub db_type: DatabaseType,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: Option<String>,
    pub credential_ref: CredentialRef,
    pub pool: PoolConfig,
    pub readonly: bool,
    /// Whether the privileged write tool may target this source (§20.2).
    /// Requires `readonly = false`; validated at construction.
    pub write_enabled: bool,
    pub allowed_schemas: Vec<String>,
    pub statement_timeout_secs: u64,
}

impl DataSourceSpec {
    /// Build a spec with sensible defaults; `credential_ref` must be supplied.
    pub fn new(
        id: impl Into<String>,
        tenant_id: impl Into<String>,
        db_type: DatabaseType,
        credential_ref: CredentialRef,
    ) -> Self {
        Self {
            id: id.into(),
            tenant_id: tenant_id.into(),
            name: String::new(),
            db_type,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref,
            pool: PoolConfig::default(),
            readonly: true,
            write_enabled: false,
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
        // A tenant-less handle could never be served on the data plane (§18.1),
        // so reject it at construction instead of failing silently later.
        if self.tenant_id.trim().is_empty() {
            return Err(PlatformError::Config(format!(
                "data source `{}` requires a tenant",
                self.id
            )));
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
        // §20.2: a writable source cannot also be a read-only one — the write
        // pool would inherit the read-only session default and fail obscurely.
        if self.write_enabled && self.readonly {
            return Err(PlatformError::Config(format!(
                "data source `{}` has write_enabled without disabling readonly",
                self.id
            )));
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

/// Stable fingerprint of every input that requires rebuilding a data source
/// connection pool (`docs/interfaces.md §9.5.1`, frozen 2026-10-27).
///
/// Only connection-relevant fields participate: `key_version`, the serialised
/// `credential_ref`, database type, host/port/database/username, pool tuning,
/// `readonly` and the schema allow-list. The display `name` and the
/// per-statement timeout are excluded because changing them does not require a
/// new connection. `allowed_schemas` is sorted so reordering the allow-list
/// alone does not trigger a reload.
pub fn fingerprint(spec: &DataSourceSpec, key_version: Option<i32>) -> String {
    let mut schemas = spec.allowed_schemas.clone();
    schemas.sort_unstable();
    schemas.dedup();
    serde_json::json!({
        "tenant_id": &spec.tenant_id,
        "key_version": key_version,
        "credential_ref": &spec.credential_ref,
        "db_type": spec.db_type.as_str(),
        "host": &spec.host,
        "port": spec.port,
        "database": &spec.database,
        "username": &spec.username,
        "pool": spec.pool,
        "readonly": spec.readonly,
        "write_enabled": spec.write_enabled,
        "allowed_schemas": schemas,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DataSourceSpec {
        let mut spec = DataSourceSpec::new(
            "ds-a",
            "t1",
            DatabaseType::Postgres,
            CredentialRef::Env {
                var: "PG_PW".into(),
            },
        );
        spec.host = Some("pg.internal".into());
        spec.port = Some(5432);
        spec.database = Some("analytics".into());
        spec.username = Some("reader".into());
        spec.pool = PoolConfig {
            max_connections: 7,
            acquire_timeout_secs: 3,
        };
        spec.readonly = true;
        spec.allowed_schemas = vec!["public".into(), "reporting".into()];
        spec
    }

    #[test]
    fn fingerprint_is_stable_for_unrelated_fields() {
        let a = spec();
        let mut b = spec();
        b.name = "renamed".into();
        b.statement_timeout_secs = 99;
        assert_eq!(fingerprint(&a, Some(1)), fingerprint(&b, Some(1)));
    }

    #[test]
    fn fingerprint_tracks_key_version() {
        let spec = spec();
        assert_ne!(fingerprint(&spec, Some(1)), fingerprint(&spec, Some(2)));
        assert_ne!(fingerprint(&spec, None), fingerprint(&spec, Some(1)));
    }

    #[test]
    fn fingerprint_tracks_credential_ref_host_pool_and_flags() {
        let base = fingerprint(&spec(), Some(1));

        let mut other_credential = spec();
        other_credential.credential_ref = CredentialRef::Env {
            var: "OTHER_PW".into(),
        };
        assert_ne!(base, fingerprint(&other_credential, Some(1)));

        let mut other_host = spec();
        other_host.host = Some("other.internal".into());
        assert_ne!(base, fingerprint(&other_host, Some(1)));

        let mut other_port = spec();
        other_port.port = Some(6432);
        assert_ne!(base, fingerprint(&other_port, Some(1)));

        let mut other_pool = spec();
        other_pool.pool.max_connections = 9;
        assert_ne!(base, fingerprint(&other_pool, Some(1)));

        let mut writable = spec();
        writable.readonly = false;
        assert_ne!(base, fingerprint(&writable, Some(1)));

        let mut fewer_schemas = spec();
        fewer_schemas.allowed_schemas = vec!["public".into()];
        assert_ne!(base, fingerprint(&fewer_schemas, Some(1)));
    }

    #[test]
    fn fingerprint_ignores_schema_order() {
        let a = spec();
        let mut b = spec();
        b.allowed_schemas.reverse();
        assert_eq!(fingerprint(&a, None), fingerprint(&b, None));
    }
}
