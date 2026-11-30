//! Connection pool registry and handle (BE-02).

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures_util::StreamExt;
use platform_core::{DatabaseType, HealthReport, PlatformError};
use secrecy::ExposeSecret;
use tokio::sync::Mutex;

/// §50: how long a probed server version is reused before asking the database
/// again. A short-lived cache keeps `gateway_status` cheap while still picking
/// up an in-place database upgrade without restarting the process.
pub const DEFAULT_SERVER_VERSION_TTL: Duration = Duration::from_secs(300);

/// Cached server version with its TTL. Failed probes do not overwrite a
/// previously cached value (stale-while-error), so a brief outage keeps the
/// last known version visible and the next call retries.
struct VersionCache {
    ttl: Duration,
    value: Option<String>,
    fetched_at: Option<Instant>,
}

impl VersionCache {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            value: None,
            fetched_at: None,
        }
    }

    /// `Some(cached)` when the entry is still within its TTL.
    fn fresh(&self) -> Option<Option<String>> {
        let at = self.fetched_at?;
        (at.elapsed() < self.ttl).then(|| self.value.clone())
    }

    /// Last known value regardless of age (used when a refresh fails).
    fn stale(&self) -> Option<Option<String>> {
        self.fetched_at.map(|_| self.value.clone())
    }

    fn store(&mut self, value: Option<String>) {
        self.value = value;
        self.fetched_at = Some(Instant::now());
    }
}

async fn cached_server_version<F, Fut>(
    cache: &Mutex<VersionCache>,
    fetch: F,
) -> Result<Option<String>, PlatformError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Option<String>, PlatformError>>,
{
    let mut cache = cache.lock().await;
    if let Some(fresh) = cache.fresh() {
        return Ok(fresh);
    }
    match fetch().await {
        Ok(version) => {
            cache.store(version.clone());
            Ok(version)
        }
        Err(err) => match cache.stale() {
            // Keep the last known version; the old timestamp makes the next
            // call retry.
            Some(stale) => Ok(stale),
            None => Err(err),
        },
    }
}

use crate::adapter::{DatabaseAdapter, MySqlAdapter, PgAdapter, SqliteAdapter};
use crate::credential::{CredentialRef, CredentialResolver};
use crate::spec::{fingerprint, DataSourceSpec};

/// A registered, ready-to-use data source. Cheap to clone.
#[derive(Clone)]
pub struct DataSourceHandle {
    id: String,
    /// Owning tenant; the data plane compares this with the caller's tenant
    /// **before** any grant check (interfaces §18.1).
    tenant_id: String,
    db_type: DatabaseType,
    readonly: bool,
    allowed_schemas: Vec<String>,
    /// Stable fingerprint of the inputs that require a pool rebuild.
    fingerprint: String,
    /// Master-key version backing an encrypted credential, if any.
    key_version: Option<i32>,
    adapter: Arc<dyn DatabaseAdapter>,
    /// Separate, non-read-only pool for the privileged write tool (§20.2).
    /// `None` unless the data source opted in with `write_enabled`.
    write_adapter: Option<Arc<dyn DatabaseAdapter>>,
    /// `max_connections` of that write pool. Session transactions reserve one
    /// connection each and keep one slot free (§20.5.3 #8).
    write_pool_capacity: usize,
    /// Jump-host tunnel, when the source uses one (§46). Kept on the handle so
    /// its lifetime matches the pools and health can report the tunnel layer.
    tunnel: Option<Arc<crate::tunnel::SshTunnel>>,
    /// §50: in-process server-version cache. `Arc` so every cloned handle
    /// shares it; first successful probe wins, failures do not overwrite a
    /// previous value and the next caller retries after the TTL.
    version_cache: Arc<Mutex<VersionCache>>,
}

impl std::fmt::Debug for DataSourceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataSourceHandle")
            .field("id", &self.id)
            .field("tenant_id", &self.tenant_id)
            .field("db_type", &self.db_type)
            .field("readonly", &self.readonly)
            .field("write_enabled", &self.write_adapter.is_some())
            .field("key_version", &self.key_version)
            .finish()
    }
}

impl DataSourceHandle {
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Tenant that owns this data source. Never empty (`validate()` enforces it).
    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }
    pub fn db_type(&self) -> DatabaseType {
        self.db_type
    }
    pub fn readonly(&self) -> bool {
        self.readonly
    }
    pub fn allowed_schemas(&self) -> &[String] {
        &self.allowed_schemas
    }

    /// Fingerprint of the connection inputs this handle was built from.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Master-key version of an encrypted credential (None for env/vault/k8s).
    pub fn key_version(&self) -> Option<i32> {
        self.key_version
    }
    pub fn adapter(&self) -> Arc<dyn DatabaseAdapter> {
        self.adapter.clone()
    }

    /// Writable adapter for the privileged write tool (§20.2). `None` when the
    /// data source did not opt in — callers must treat that as "tool absent".
    pub fn write_adapter(&self) -> Option<Arc<dyn DatabaseAdapter>> {
        self.write_adapter.clone()
    }

    /// Capacity of the write pool, or 0 when the source did not opt in.
    pub fn write_pool_capacity(&self) -> usize {
        self.write_pool_capacity
    }

    /// Jump-host tunnel, if this source uses one (§46).
    pub fn tunnel(&self) -> Option<Arc<crate::tunnel::SshTunnel>> {
        self.tunnel.clone()
    }

    /// §50: cached server version for `gateway_status` / health display.
    ///
    /// Reused for [`DEFAULT_SERVER_VERSION_TTL`]; an expired entry is probed
    /// again. A failed probe serves the last known value when present and
    /// leaves the timestamp stale so the next call retries; a rebuilt handle
    /// resets the cache.
    pub async fn server_version(&self) -> Result<Option<String>, PlatformError> {
        cached_server_version(&self.version_cache, || self.adapter.server_version()).await
    }
}

/// §48.1: upper bound on concurrent health probes issued by one
/// `health_check_all` pass. Bounds load on both the control plane and the
/// target databases when many sources are unreachable.
pub const HEALTH_CHECK_CONCURRENCY: usize = 4;

/// Thread-safe registry of live data sources. Cloning shares the same map.
#[derive(Clone)]
pub struct DataSourceRegistry {
    handles: Arc<DashMap<String, DataSourceHandle>>,
    /// §48.1: last known health per source id. Written by probes, read by the
    /// request path (`cached_health`) so an unreachable source never blocks a
    /// list/detail response.
    health: Arc<DashMap<String, HealthReport>>,
    version_ttl: Duration,
}

impl Default for DataSourceRegistry {
    fn default() -> Self {
        Self {
            handles: Arc::new(DashMap::new()),
            health: Arc::new(DashMap::new()),
            version_ttl: DEFAULT_SERVER_VERSION_TTL,
        }
    }
}

impl DataSourceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// §50: override the server-version cache TTL (tests / embedding).
    #[must_use]
    pub fn with_version_ttl(mut self, ttl: Duration) -> Self {
        self.version_ttl = ttl;
        self
    }

    pub fn register(&self, handle: DataSourceHandle) {
        // §48.1: a (re)built pool invalidates the previous snapshot.
        self.health.remove(&handle.id);
        self.handles.insert(handle.id.clone(), handle);
    }

    pub fn get(&self, id: &str) -> Option<DataSourceHandle> {
        self.handles.get(id).map(|h| h.clone())
    }

    pub fn remove(&self, id: &str) -> Option<DataSourceHandle> {
        self.health.remove(id);
        self.handles.remove(id).map(|(_, h)| h)
    }

    /// §48.1: last known health for `id`, or `None` before the first probe (or
    /// after a rebuild). Pure in-memory; never touches the database, so callers
    /// on the request path cannot be stalled by an unreachable source.
    pub fn cached_health(&self, id: &str) -> Option<HealthReport> {
        if !self.handles.contains_key(id) {
            return None;
        }
        self.health.get(id).map(|entry| entry.value().clone())
    }

    /// §48.1: publish a fresh report (e.g. after `POST /datasources/{id}/test`).
    /// Ignored when the source is no longer registered.
    pub fn record_health(&self, id: &str, report: HealthReport) {
        if self.handles.contains_key(id) {
            self.health.insert(id.to_string(), report);
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.handles.contains_key(id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.handles.iter().map(|e| e.key().clone()).collect()
    }

    /// Ids owned by `tenant_id` — the only set the data plane may expose to that
    /// tenant (interfaces §18.1). Unsorted; callers sort when order matters.
    pub fn ids_for_tenant(&self, tenant_id: &str) -> Vec<String> {
        self.handles
            .iter()
            .filter(|e| e.value().tenant_id == tenant_id)
            .map(|e| e.key().clone())
            .collect()
    }

    /// Fetch a handle only when it belongs to `tenant_id`. This is the single
    /// hard-boundary primitive: `None` means "not this tenant's" and callers
    /// surface it as 404, never 403.
    pub fn get_for_tenant(&self, tenant_id: &str, id: &str) -> Option<DataSourceHandle> {
        self.get(id).filter(|handle| handle.tenant_id == tenant_id)
    }

    pub fn len(&self) -> usize {
        self.handles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }

    /// Probe one data source; unreachable sources report `Unhealthy` rather than erroring.
    pub async fn health_check(&self, id: &str) -> Result<HealthReport, PlatformError> {
        let handle = self
            .get(id)
            .ok_or_else(|| PlatformError::DataSourceNotFound(id.to_string()))?;
        // §46.6: a dead tunnel is reported as the tunnel layer, without paying a
        // full DB timeout first. The prefix lets operators tell the two apart.
        if let Some(tunnel) = handle.tunnel() {
            if let crate::tunnel::TunnelState::Down { reason } = tunnel.state().await {
                let report = HealthReport::unhealthy(format!("ssh_tunnel: {reason}"));
                self.record_health(id, report.clone());
                return Ok(report);
            }
        }
        let started = Instant::now();
        // §48: the version probe is best-effort and shares the 5s budget; a
        // failure there must not turn a reachable source unhealthy.
        let probe = tokio::time::timeout(Duration::from_secs(5), async {
            handle.adapter.ping().await?;
            // §50: seeds/reuses the per-handle cache; a failure here is
            // best-effort and must not change the health verdict.
            Ok::<Option<String>, PlatformError>(handle.server_version().await.unwrap_or(None))
        })
        .await;
        let elapsed = started.elapsed().as_millis() as u64;
        let report = match probe {
            Ok(Ok(version)) => HealthReport::healthy(elapsed).with_server_version(version),
            Ok(Err(e)) => HealthReport::unhealthy(e.to_string()),
            Err(_) => HealthReport::unhealthy("health check timed out after 5s".to_string()),
        };
        self.record_health(id, report.clone());
        Ok(report)
    }

    /// Probe every registered data source with bounded concurrency (§48.1) so a
    /// few unreachable sources cannot make the 15s reporter run back-to-back.
    pub async fn health_check_all(&self) -> Vec<(String, HealthReport)> {
        let ids = self.ids();
        futures_util::stream::iter(ids)
            .map(|id| async move {
                let report = self
                    .health_check(&id)
                    .await
                    .unwrap_or_else(|e| HealthReport::unhealthy(e.to_string()));
                (id, report)
            })
            .buffer_unordered(HEALTH_CHECK_CONCURRENCY)
            .collect()
            .await
    }

    /// Resolve the credential, open the pool and register the adapter.
    ///
    /// Compatibility wrapper: the fingerprint and key version are derived from
    /// `spec.credential_ref`. The reconcile loop in `platform-server` uses
    /// [`Self::register_from_spec_with_fingerprint`] so it can mirror the
    /// persisted `key_version` column exactly.
    pub async fn register_from_spec(
        &self,
        spec: &DataSourceSpec,
        resolver: &dyn CredentialResolver,
    ) -> Result<DataSourceHandle, PlatformError> {
        let key_version = credential_key_version(&spec.credential_ref);
        let fingerprint = fingerprint(spec, key_version);
        self.register_from_spec_with_fingerprint(
            spec,
            resolver,
            fingerprint,
            key_version,
            &RegistryOptions::from_env(),
        )
        .await
    }

    /// Like [`Self::register_from_spec`], but with the fingerprint and key
    /// version supplied by the caller (the reconcile loop computes them from
    /// the persisted row). Replaces any handle already registered under the
    /// same id; the previous handle is dropped, closing its pool.
    pub async fn register_from_spec_with_fingerprint(
        &self,
        spec: &DataSourceSpec,
        resolver: &dyn CredentialResolver,
        fingerprint: String,
        key_version: Option<i32>,
        options: &RegistryOptions,
    ) -> Result<DataSourceHandle, PlatformError> {
        spec.validate()?;
        // §46.6: build the tunnel first — both pools share it, and a jump-host
        // failure must abort the build instead of falling back to a direct
        // connection.
        let tunnel = open_tunnel(spec, resolver, options).await?;
        let tunnel_addr = tunnel.as_ref().map(|t| t.local_addr());
        // SQLite is a local file: no network credential is involved.
        let password = match spec.db_type {
            DatabaseType::Sqlite => None,
            _ => Some(resolver.resolve_for(&spec.credential_ref, &spec.id).await?),
        };
        let secret = password.as_ref().map(|p| p.expose_secret()).unwrap_or("");

        // §20.2: the write path gets its own pool; it never shares a read-only
        // connection, so the read-only session default cannot leak into it.
        // Built **first**: a brand-new SQLite file cannot be opened by the
        // read-only pool (`create_if_missing(false)`), so the writable pool
        // has to create it first.
        let write_adapter = if spec.write_enabled {
            Some(build_adapter(spec, secret, false, tunnel_addr).await?)
        } else {
            None
        };
        // §20.2 #3: the read path stays read-only even on a source that opted
        // into writes — `write_enabled` is permission to add a *second* pool,
        // not to loosen the one every read tool uses.
        let adapter = build_adapter(
            spec,
            secret,
            spec.readonly || spec.write_enabled,
            tunnel_addr,
        )
        .await?;

        let handle = DataSourceHandle {
            id: spec.id.clone(),
            tenant_id: spec.tenant_id.clone(),
            db_type: spec.db_type,
            readonly: spec.readonly,
            allowed_schemas: spec.allowed_schemas.clone(),
            fingerprint,
            key_version,
            adapter,
            write_adapter,
            write_pool_capacity: if spec.write_enabled {
                spec.pool.max_connections as usize
            } else {
                0
            },
            tunnel,
            version_cache: Arc::new(Mutex::new(VersionCache::new(self.version_ttl))),
        };
        self.register(handle.clone());
        Ok(handle)
    }
}

/// Build one adapter over a fresh pool. `readonly` is passed explicitly so the
/// write pool (§20.2) can use the same code path with the guarantee switched off.
async fn build_adapter(
    spec: &DataSourceSpec,
    secret: &str,
    readonly: bool,
    tunnel_addr: Option<std::net::SocketAddr>,
) -> Result<Arc<dyn DatabaseAdapter>, PlatformError> {
    Ok(match spec.db_type {
        DatabaseType::Postgres => {
            let (host, port) = target_endpoint(spec, 5432, tunnel_addr);
            let url = network_url("postgres", spec, secret, &host, port)?;
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(spec.pool.max_connections)
                .acquire_timeout(Duration::from_secs(spec.pool.acquire_timeout_secs))
                .connect(&url)
                .await?;
            Arc::new(PgAdapter::new(
                pool,
                spec.allowed_schemas.clone(),
                spec.statement_timeout_secs,
                readonly,
            ))
        }
        DatabaseType::Mysql => {
            let (host, port) = target_endpoint(spec, 3306, tunnel_addr);
            let url = network_url("mysql", spec, secret, &host, port)?;
            let pool = sqlx::mysql::MySqlPoolOptions::new()
                .max_connections(spec.pool.max_connections)
                .acquire_timeout(Duration::from_secs(spec.pool.acquire_timeout_secs))
                .connect(&url)
                .await?;
            Arc::new(MySqlAdapter::new(
                pool,
                spec.allowed_schemas.clone(),
                spec.statement_timeout_secs,
                readonly,
            ))
        }
        DatabaseType::Sqlite => {
            let path = spec.database.clone().unwrap_or_default();
            let mut opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&path);
            if readonly {
                opts = opts.read_only(true).create_if_missing(false);
            } else {
                opts = opts.create_if_missing(true);
            }
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(spec.pool.max_connections)
                .acquire_timeout(Duration::from_secs(spec.pool.acquire_timeout_secs))
                .connect_with(opts)
                .await?;
            Arc::new(
                SqliteAdapter::new(pool, spec.statement_timeout_secs)
                    .with_allowed_schemas(spec.allowed_schemas.clone()),
            )
        }
    })
}

/// Endpoint the pools actually dial: loopback when tunnelled, the configured
/// host otherwise (§46.1 #2).
fn target_endpoint(
    spec: &DataSourceSpec,
    default_port: u16,
    tunnel_addr: Option<std::net::SocketAddr>,
) -> (String, u16) {
    match tunnel_addr {
        Some(addr) => (addr.ip().to_string(), addr.port()),
        None => (
            spec.host.clone().unwrap_or_else(|| "localhost".into()),
            spec.port.unwrap_or(default_port),
        ),
    }
}

/// Platform-level policy for SSH tunnels (§46.6). Read from the environment so
/// every process (server, cli, admin) agrees on the switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryOptions {
    /// PLATFORM_SSH_TUNNEL_ENABLED (default false). When off, a stored tunnel is
    /// a configuration error — never a silent fallback to a direct connection.
    pub allow_ssh_tunnel: bool,
    /// PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY (default false): permits a missing
    /// host-key pin. Each connection logs a warning when it is used.
    pub allow_insecure_ssh_host_key: bool,
}

impl RegistryOptions {
    pub fn from_env() -> Self {
        Self {
            allow_ssh_tunnel: env_flag("PLATFORM_SSH_TUNNEL_ENABLED"),
            allow_insecure_ssh_host_key: env_flag("PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY"),
        }
    }
}

impl Default for RegistryOptions {
    fn default() -> Self {
        Self::from_env()
    }
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).ok().as_deref(),
        Some("1" | "true" | "TRUE" | "True")
    )
}

/// Open the jump-host tunnel for a source, honouring the global switch.
async fn open_tunnel(
    spec: &DataSourceSpec,
    resolver: &dyn CredentialResolver,
    options: &RegistryOptions,
) -> Result<Option<Arc<crate::tunnel::SshTunnel>>, PlatformError> {
    let Some(tunnel) = &spec.ssh_tunnel else {
        return Ok(None);
    };
    if !options.allow_ssh_tunnel {
        return Err(PlatformError::Config(format!(
            "data source `{}` uses an ssh tunnel but PLATFORM_SSH_TUNNEL_ENABLED is off",
            spec.id
        )));
    }

    // v1: the secret always comes from the encrypted column (§46.9).
    let secret = resolver
        .resolve_scoped(crate::crypto::SSH_SECRET_SCOPE, &spec.id, &tunnel.secret)
        .await?;
    let auth = match tunnel.auth {
        crate::spec::SshAuthKind::Password => crate::tunnel::SshAuth::Password(secret),
        crate::spec::SshAuthKind::PrivateKey => crate::tunnel::SshAuth::PrivateKey {
            key: secret,
            passphrase: None,
        },
    };
    let cfg = crate::tunnel::SshTunnelConfig {
        host: tunnel.host.clone(),
        port: tunnel.port,
        user: tunnel.user.clone(),
        auth,
        host_key_sha256: tunnel.host_key_sha256.clone(),
        connect_timeout_secs: tunnel.connect_timeout_secs,
        keepalive_secs: tunnel.keepalive_secs,
        allow_insecure_host_key: options.allow_insecure_ssh_host_key,
    };
    let target_port = spec.port.unwrap_or(match spec.db_type {
        DatabaseType::Mysql => 3306,
        _ => 5432,
    });
    // Read pool + write pool + a little headroom (§5.4).
    let max_channels = (spec.pool.max_connections as usize) * 2 + 4;
    let tunnel = crate::tunnel::open(
        &spec.id,
        cfg,
        spec.host.clone().unwrap_or_default(),
        target_port,
        max_channels,
    )
    .await?;
    Ok(Some(tunnel))
}
/// Whether a registered handle must be replaced because its connection
/// inputs changed (`docs/interfaces.md §9.5.1`). Pure so the reconcile loop
/// can be unit-tested without opening a pool.
pub fn needs_reload(existing: &DataSourceHandle, desired_fingerprint: &str) -> bool {
    existing.fingerprint != desired_fingerprint
}

/// Key version carried by an encrypted credential reference.
fn credential_key_version(reference: &CredentialRef) -> Option<i32> {
    match reference {
        CredentialRef::Encrypted { key_version, .. } => i32::try_from(*key_version).ok(),
        _ => None,
    }
}

fn network_url(
    scheme: &str,
    spec: &DataSourceSpec,
    password: &str,
    host: &str,
    port: u16,
) -> Result<String, PlatformError> {
    let database = spec.database.clone().unwrap_or_default();
    let user = spec.username.clone().unwrap_or_default();
    Ok(format!(
        "{scheme}://{}:{}@{host}:{port}/{database}",
        encode_userinfo(&user),
        encode_userinfo(password)
    ))
}

/// Percent-encode user/password so passwords with `@:/` do not corrupt the URL.
fn encode_userinfo(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::EnvResolver;
    use crate::spec::PoolConfig;

    fn sqlite_spec(path: &str) -> DataSourceSpec {
        let mut spec = DataSourceSpec::new(
            "local",
            "t1",
            DatabaseType::Sqlite,
            CredentialRef::Env {
                var: "UNUSED".into(),
            },
        );
        spec.database = Some(path.to_string());
        spec.readonly = false;
        spec.pool = PoolConfig {
            max_connections: 1,
            acquire_timeout_secs: 5,
        };
        spec
    }

    #[tokio::test]
    async fn tenant_scoped_lookup_never_crosses_tenants() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tenant.db").to_string_lossy().to_string();
        let registry = DataSourceRegistry::new();
        registry
            .register_from_spec(&sqlite_spec(&path), &EnvResolver)
            .await
            .unwrap();

        assert_eq!(registry.ids_for_tenant("t1"), vec!["local".to_string()]);
        assert!(registry.ids_for_tenant("t2").is_empty());
        assert!(registry.get_for_tenant("t1", "local").is_some());
        assert!(
            registry.get_for_tenant("t2", "local").is_none(),
            "§18.1: another tenant's handle must not be reachable"
        );
    }

    #[test]
    fn userinfo_is_percent_encoded() {
        assert_eq!(encode_userinfo("p@ss:w/rd"), "p%40ss%3Aw%2Frd");
        assert_eq!(encode_userinfo("plain"), "plain");
    }

    #[tokio::test]
    async fn registers_and_health_checks_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let path_str = path.to_string_lossy().to_string();
        // create the file
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&path_str)
                .create_if_missing(true);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .connect_with(opts)
                .await
                .unwrap();
            sqlx::query("CREATE TABLE t (id INTEGER)")
                .execute(&pool)
                .await
                .unwrap();
        }

        let registry = DataSourceRegistry::new();
        let handle = registry
            .register_from_spec(&sqlite_spec(&path_str), &EnvResolver)
            .await
            .unwrap();
        assert_eq!(handle.id(), "local");
        assert!(registry.contains("local"));
        assert_eq!(registry.len(), 1);

        let report = registry.health_check("local").await.unwrap();
        assert_eq!(report.status, platform_core::HealthStatus::Healthy);
        assert!(report.latency_ms.is_some());
        let version = report.server_version.expect("sqlite version");
        assert!(
            version.starts_with("3."),
            "unexpected sqlite version {version}"
        );

        let missing = registry.health_check("nope").await.unwrap_err();
        assert!(matches!(missing, PlatformError::DataSourceNotFound(_)));

        assert!(registry.remove("local").is_some());
        assert!(registry.is_empty());
    }

    #[tokio::test]
    async fn unreachable_source_reports_unhealthy_not_panic() {
        let mut spec = DataSourceSpec::new(
            "pg",
            "t1",
            DatabaseType::Postgres,
            CredentialRef::Env {
                var: "PG_TEST_MISSING".into(),
            },
        );
        spec.host = Some("127.0.0.1".into());
        spec.port = Some(1); // nothing listens here
        spec.database = Some("nope".into());
        spec.username = Some("nobody".into());
        spec.pool = PoolConfig {
            max_connections: 1,
            acquire_timeout_secs: 1,
        };

        let registry = DataSourceRegistry::new();
        let err = registry
            .register_from_spec(&spec, &EnvResolver)
            .await
            .unwrap_err();
        // Credential is resolved first, so this fails on the missing env var.
        assert!(matches!(err, PlatformError::CredentialNotFound(_)));

        std::env::set_var("PG_TEST_MISSING", "secret");
        let err = registry
            .register_from_spec(&spec, &EnvResolver)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformError::DatabaseError(_) | PlatformError::Internal(_)
        ));
    }

    /// §46.6: with the global switch off a stored tunnel must fail the build,
    /// never silently fall back to a direct connection.
    #[tokio::test]
    async fn tunnel_switch_off_fails_closed() {
        let mut spec = DataSourceSpec::new(
            "pg",
            "t1",
            DatabaseType::Postgres,
            CredentialRef::Env {
                var: "PG_TEST_MISSING".into(),
            },
        );
        spec.host = Some("127.0.0.1".into());
        spec.port = Some(1);
        spec.database = Some("nope".into());
        spec.username = Some("nobody".into());
        spec.ssh_tunnel = Some(crate::spec::SshTunnelSpec {
            host: "bastion.example.com".into(),
            port: 22,
            user: "gateway".into(),
            auth: crate::spec::SshAuthKind::Password,
            secret: CredentialRef::Env {
                var: "SSH_PW".into(),
            },
            host_key_sha256: Some("SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho".into()),
            connect_timeout_secs: 10,
            keepalive_secs: 30,
        });

        let registry = DataSourceRegistry::new();
        let err = registry
            .register_from_spec_with_fingerprint(
                &spec,
                &EnvResolver,
                "fp".into(),
                None,
                &RegistryOptions {
                    allow_ssh_tunnel: false,
                    allow_insecure_ssh_host_key: false,
                },
            )
            .await
            .expect_err("must fail closed");
        assert!(matches!(
            err,
            PlatformError::Config(ref m) if m.contains("PLATFORM_SSH_TUNNEL_ENABLED")
        ));
    }
    #[tokio::test]
    async fn fingerprint_change_marks_handle_for_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reload.db");
        let path_str = path.to_string_lossy().to_string();
        let registry = DataSourceRegistry::new();
        let spec = sqlite_spec(&path_str);
        let expected = fingerprint(&spec, None);

        let handle = registry
            .register_from_spec(&spec, &EnvResolver)
            .await
            .unwrap();
        assert_eq!(handle.fingerprint(), expected.as_str());
        assert_eq!(handle.key_version(), None);
        assert!(!needs_reload(&handle, &expected));
        assert!(needs_reload(&handle, &format!("{expected}-changed")));

        let replaced = registry
            .register_from_spec_with_fingerprint(
                &spec,
                &EnvResolver,
                "fp-2".into(),
                Some(3),
                &RegistryOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(replaced.fingerprint(), "fp-2");
        assert_eq!(replaced.key_version(), Some(3));
        assert_eq!(registry.len(), 1);
    }

    /// §50: reuse within the TTL, refresh after it, and keep the last known
    /// value when a refresh fails (the next call retries).
    #[tokio::test]
    async fn version_cache_reuses_until_ttl_then_refreshes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = Mutex::new(VersionCache::new(Duration::from_millis(50)));
        let calls = AtomicUsize::new(0);

        let first = cached_server_version(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok::<Option<String>, PlatformError>(Some("v1".into())) }
        })
        .await
        .unwrap();
        assert_eq!(first.as_deref(), Some("v1"));

        let cached = cached_server_version(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok::<Option<String>, PlatformError>(Some("unexpected".into())) }
        })
        .await
        .unwrap();
        assert_eq!(cached.as_deref(), Some("v1"));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "TTL hit must not refetch");

        tokio::time::sleep(Duration::from_millis(60)).await;
        let refreshed = cached_server_version(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok::<Option<String>, PlatformError>(Some("v2".into())) }
        })
        .await
        .unwrap();
        assert_eq!(refreshed.as_deref(), Some("v2"));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "expired entry must refetch"
        );

        tokio::time::sleep(Duration::from_millis(60)).await;
        let stale = cached_server_version(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<Option<String>, PlatformError>(PlatformError::Internal("down".into())) }
        })
        .await
        .unwrap();
        assert_eq!(stale.as_deref(), Some("v2"), "failure keeps the last value");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    /// A failed first probe is not cached: every call retries.
    #[tokio::test]
    async fn version_cache_does_not_cache_failures() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = Mutex::new(VersionCache::new(Duration::from_secs(300)));
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let result = cached_server_version(&cache, || {
                calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err::<Option<String>, PlatformError>(PlatformError::Internal("down".into()))
                }
            })
            .await;
            assert!(result.is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    use crate::adapter::{QueryLimits, StatementOutcome};
    use platform_core::{QueryResult, SearchResult, TableInfo, TableSchema};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Minimal adapter that records how many probes are in flight at once.
    struct CountingAdapter {
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        pings: Arc<AtomicUsize>,
        delay: Duration,
    }

    #[async_trait::async_trait]
    impl DatabaseAdapter for CountingAdapter {
        fn db_type(&self) -> DatabaseType {
            DatabaseType::Sqlite
        }

        async fn ping(&self) -> Result<(), PlatformError> {
            self.pings.fetch_add(1, Ordering::SeqCst);
            let current = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(current, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }

        async fn list_schemas(&self) -> Result<Vec<String>, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn list_tables(
            &self,
            _schema: Option<&str>,
        ) -> Result<Vec<TableInfo>, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn describe_table(
            &self,
            _schema: Option<&str>,
            _table: &str,
        ) -> Result<TableSchema, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn execute_readonly(
            &self,
            _sql: &str,
            _limits: QueryLimits,
        ) -> Result<QueryResult, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn execute_statement(
            &self,
            _sql: &str,
            _expect_rows: bool,
            _max_bytes: usize,
        ) -> Result<StatementOutcome, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn begin_session(
            &self,
        ) -> Result<Box<dyn crate::adapter::StatementSession>, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn sample_data(
            &self,
            _schema: Option<&str>,
            _table: &str,
            _limit: usize,
        ) -> Result<QueryResult, PlatformError> {
            unreachable!("not used by health tests")
        }

        async fn search_schema(&self, _keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
            unreachable!("not used by health tests")
        }
    }

    fn handle_with(id: &str, adapter: Arc<dyn DatabaseAdapter>) -> DataSourceHandle {
        DataSourceHandle {
            id: id.to_string(),
            tenant_id: "t1".to_string(),
            db_type: DatabaseType::Sqlite,
            readonly: true,
            allowed_schemas: Vec::new(),
            fingerprint: format!("fp-{id}"),
            key_version: None,
            adapter,
            write_adapter: None,
            write_pool_capacity: 0,
            tunnel: None,
            version_cache: Arc::new(Mutex::new(VersionCache::new(Duration::from_secs(300)))),
        }
    }

    /// §48.1 reverse guard: cached reads never call the adapter, and a rebuild
    /// or removal drops the snapshot so a stale verdict cannot leak.
    #[tokio::test]
    async fn cached_health_never_probes_and_is_cleared_on_register_and_remove() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let pings = Arc::new(AtomicUsize::new(0));
        let adapter: Arc<dyn DatabaseAdapter> = Arc::new(CountingAdapter {
            active: active.clone(),
            max_active: peak.clone(),
            pings: pings.clone(),
            delay: Duration::ZERO,
        });
        let registry = DataSourceRegistry::new();
        registry.register(handle_with("ds", adapter));

        assert!(
            registry.cached_health("ds").is_none(),
            "no probe has happened yet"
        );
        let report = registry.health_check("ds").await.unwrap();
        assert_eq!(report.status, platform_core::HealthStatus::Healthy);
        assert_eq!(pings.load(Ordering::SeqCst), 1);

        for _ in 0..5 {
            assert!(registry.cached_health("ds").is_some());
        }
        assert_eq!(
            pings.load(Ordering::SeqCst),
            1,
            "cache reads must not touch the database"
        );

        // Re-registering (pool rebuild) invalidates the old snapshot.
        let rebuilt: Arc<dyn DatabaseAdapter> = Arc::new(CountingAdapter {
            active,
            max_active: peak,
            pings: pings.clone(),
            delay: Duration::ZERO,
        });
        registry.register(handle_with("ds", rebuilt));
        assert!(
            registry.cached_health("ds").is_none(),
            "rebuild must invalidate the snapshot"
        );

        // Removing a source drops its snapshot too.
        assert!(registry.health_check("ds").await.is_ok());
        assert!(registry.cached_health("ds").is_some());
        registry.remove("ds");
        assert!(registry.cached_health("ds").is_none());
    }

    /// §48.1: `health_check_all` must overlap probes, but only up to the fixed
    /// bound — serial ⇒ peak 1, unbounded ⇒ peak 8.
    #[tokio::test]
    async fn health_check_all_is_bounded() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let registry = DataSourceRegistry::new();
        for i in 0..8 {
            let adapter: Arc<dyn DatabaseAdapter> = Arc::new(CountingAdapter {
                active: active.clone(),
                max_active: peak.clone(),
                pings: Arc::new(AtomicUsize::new(0)),
                delay: Duration::from_millis(30),
            });
            registry.register(handle_with(&format!("ds{i}"), adapter));
        }

        let reports = registry.health_check_all().await;
        assert_eq!(reports.len(), 8);
        let observed = peak.load(Ordering::SeqCst);
        assert!(observed >= 2, "probing ran serially (peak={observed})");
        assert!(
            observed <= HEALTH_CHECK_CONCURRENCY,
            "probing was unbounded (peak={observed})"
        );
    }
}
