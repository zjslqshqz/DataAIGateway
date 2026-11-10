//! Data source specification passed to [`crate::DataSourceRegistry::register_from_spec`].

use platform_core::{DatabaseType, PlatformError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
    /// Jump-host tunnel (§46). `None` = direct connection. SQLite rejects it in
    /// `validate()`.
    pub ssh_tunnel: Option<SshTunnelSpec>,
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
            ssh_tunnel: None,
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
        // §46.2: SQLite is a local file — no jump host makes sense.
        if self.ssh_tunnel.is_some() && self.db_type == DatabaseType::Sqlite {
            return Err(PlatformError::Config(format!(
                "sqlite data source `{}` cannot use an ssh tunnel",
                self.id
            )));
        }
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

/// Jump-host tunnel attached to a data source (§46.1).
///
/// The credential itself is a [`CredentialRef`] so it travels through the same
/// resolver and master-key rotation as the DB password; it must resolve with
/// the `ssh-secret` AAD scope (§46.4).
#[derive(Clone, Debug)]
pub struct SshTunnelSpec {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: SshAuthKind,
    /// Encrypted envelope (or another reference) holding the SSH secret.
    pub secret: CredentialRef,
    /// Pinned host key; `None` only when insecure mode is enabled (§46.6).
    pub host_key_sha256: Option<String>,
    pub connect_timeout_secs: u64,
    pub keepalive_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAuthKind {
    Password,
    PrivateKey,
}

impl SshAuthKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::PrivateKey => "private_key",
        }
    }
}

/// Wire shape stored in the `ssh_tunnel` JSONB column (§46.3). Non-secret only;
/// the secret lives in `ssh_secret_enc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshTunnelJson {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub user: String,
    pub auth: SshAuthKind,
    #[serde(default)]
    pub host_key_sha256: Option<String>,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u64,
}

fn default_ssh_port() -> u16 {
    crate::tunnel::DEFAULT_SSH_PORT
}

fn default_connect_timeout() -> u64 {
    crate::tunnel::DEFAULT_CONNECT_TIMEOUT_SECS
}

fn default_keepalive() -> u64 {
    crate::tunnel::DEFAULT_KEEPALIVE_SECS
}
impl SshTunnelSpec {
    /// Every field that requires a pool rebuild (§46.5). The secret is reduced
    /// to a digest so the plaintext never reaches the fingerprint string.
    fn fingerprint_parts(&self) -> serde_json::Value {
        serde_json::json!({
            "host": self.host,
            "port": self.port,
            "user": self.user,
            "auth": self.auth.as_str(),
            "host_key_sha256": self.host_key_sha256,
            "connect_timeout_secs": self.connect_timeout_secs,
            "keepalive_secs": self.keepalive_secs,
        })
    }

    /// Digest of the stored secret envelope (§46.5). AEAD re-encryption uses a
    /// fresh nonce every time, so re-saving the same secret also changes the
    /// digest — which is the intended behaviour (the credential may have been
    /// rotated).
    pub fn secret_digest(&self) -> Option<String> {
        let serialized = serde_json::to_vec(&self.secret).ok()?;
        let digest = Sha256::digest(serialized);
        Some(hex(&digest))
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut acc, b| {
            let _ = write!(acc, "{b:02x}");
            acc
        })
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
        "ssh_tunnel": spec.ssh_tunnel.as_ref().map(SshTunnelSpec::fingerprint_parts),
        "ssh_secret_digest": spec.ssh_tunnel.as_ref().and_then(SshTunnelSpec::secret_digest),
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

    fn tunnel(pin: &str, secret_var: &str) -> SshTunnelSpec {
        SshTunnelSpec {
            host: "bastion.example.com".into(),
            port: 22,
            user: "gateway".into(),
            auth: SshAuthKind::Password,
            secret: CredentialRef::Env {
                var: secret_var.into(),
            },
            host_key_sha256: Some(pin.into()),
            connect_timeout_secs: 10,
            keepalive_secs: 30,
        }
    }

    /// §46.5: the tunnel block and the secret digest are part of the fingerprint,
    /// so editing either one rebuilds the pool within one reconcile pass.
    #[test]
    fn fingerprint_tracks_ssh_tunnel_and_secret() {
        let mut a = spec();
        let plain = fingerprint(&a, None);

        a.ssh_tunnel = Some(tunnel(
            "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho",
            "SSH_PW",
        ));
        let tunnelled = fingerprint(&a, None);
        assert_ne!(
            plain, tunnelled,
            "adding a tunnel must change the fingerprint"
        );

        // Different secret reference ⇒ different digest ⇒ rebuild.
        a.ssh_tunnel = Some(tunnel(
            "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho",
            "SSH_PW_2",
        ));
        assert_ne!(tunnelled, fingerprint(&a, None));

        // Different pin ⇒ rebuild.
        a.ssh_tunnel = Some(tunnel(
            "SHA256:0N0PhJccMmgkFUqhQTVHh5p8bD9IfRqLWqzygI67kXs",
            "SSH_PW_2",
        ));
        assert_ne!(tunnelled, fingerprint(&a, None));

        // Unrelated field still does not.
        a.name = "renamed".into();
        let before = fingerprint(&a, None);
        a.statement_timeout_secs = 99;
        assert_eq!(before, fingerprint(&a, None));
    }

    /// §46.2: SQLite is a local file — a tunnel is a configuration error.
    #[test]
    fn sqlite_rejects_ssh_tunnel() {
        let mut spec = DataSourceSpec::new(
            "local",
            "t1",
            DatabaseType::Sqlite,
            CredentialRef::Env { var: "X".into() },
        );
        spec.database = Some("/tmp/x.db".into());
        spec.ssh_tunnel = Some(tunnel(
            "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho",
            "S",
        ));
        assert!(
            matches!(spec.validate(), Err(PlatformError::Config(m)) if m.contains("ssh tunnel"))
        );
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
