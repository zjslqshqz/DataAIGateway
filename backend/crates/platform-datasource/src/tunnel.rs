//! SSH jump-host tunnel for data sources (interfaces §46).
//!
//! One tunnel per data source: a single SSH session to the jump host, a
//! **loopback-only** TCP listener, and one direct-tcpip channel per accepted
//! connection. The data-source pools then point at SshTunnel::local_addr()
//! instead of the database host (§46.1 #2).
//!
//! Failure semantics (§46.6): everything that goes wrong on the jump-host layer
//! surfaces as PlatformError::SshTunnelUnreachable (HTTP 502, retryable), so
//! callers can tell "jump host is down" from "database is down". The human
//! readable cause goes to the log and to TunnelState::Down, never into
//! data.error.details (which is frozen to datasource_id, §45.2).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_core::PlatformError;
use russh::client::{self, Handle};
use russh::keys::{decode_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Defaults and bounds frozen in interfaces.md §46.2.
pub const DEFAULT_SSH_PORT: u16 = 22;
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;
pub const MAX_CONNECT_TIMEOUT_SECS: u64 = 10;
pub const DEFAULT_KEEPALIVE_SECS: u64 = 30;
pub const MIN_KEEPALIVE_SECS: u64 = 10;
pub const MAX_KEEPALIVE_SECS: u64 = 300;

pub const METRIC_STATE: &str = "platform_ssh_tunnel_state";
pub const METRIC_RECONNECTS: &str = "platform_ssh_tunnel_reconnects_total";
pub const METRIC_HANDSHAKE_SECONDS: &str = "platform_ssh_tunnel_handshake_seconds";

/// Fixed reconnect schedule (seconds). The last step repeats — never grows.
/// Doubling backoff turns a long outage into a nearly permanent one
/// (team-collaboration §14.1 #16).
const RECONNECT_BACKOFF_SECS: [u64; 4] = [1, 2, 5, 10];

/// Consecutive failures after which the tunnel reports Down. It keeps retrying
/// at the capped interval: a jump host can come back at any time and the pool
/// must heal without a process restart.
const FAILURES_BEFORE_DOWN: u32 = 10;

/// How often the idle accept loop re-checks whether the session died.
const ACCEPT_TICK: Duration = Duration::from_millis(500);

/// Which credential authenticates the SSH user (§46.2).
pub enum SshAuth {
    Password(SecretString),
    PrivateKey {
        key: SecretString,
        passphrase: Option<SecretString>,
    },
}

impl fmt::Debug for SshAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print key material, not even a prefix.
        match self {
            Self::Password(_) => f.write_str("Password(<redacted>)"),
            Self::PrivateKey { passphrase, .. } => f
                .debug_struct("PrivateKey")
                .field("key", &"<redacted>")
                .field("passphrase", &passphrase.is_some())
                .finish(),
        }
    }
}

/// Non-secret jump-host configuration plus the secret material (§46.1).
#[derive(Debug)]
pub struct SshTunnelConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: SshAuth,
    /// Pinned host-key fingerprint, SHA256:<43 base64 chars> (§46.2).
    /// Required unless allow_insecure_host_key is on.
    pub host_key_sha256: Option<String>,
    pub connect_timeout_secs: u64,
    pub keepalive_secs: u64,
    /// Global escape hatch (PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY). When on, the
    /// fingerprint may be omitted and any host key is accepted.
    pub allow_insecure_host_key: bool,
}

impl Default for SshTunnelConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: DEFAULT_SSH_PORT,
            user: String::new(),
            auth: SshAuth::Password(SecretString::from(String::new())),
            host_key_sha256: None,
            connect_timeout_secs: DEFAULT_CONNECT_TIMEOUT_SECS,
            keepalive_secs: DEFAULT_KEEPALIVE_SECS,
            allow_insecure_host_key: false,
        }
    }
}

fn invalid(field: &str, why: impl fmt::Display) -> PlatformError {
    // HTTP 400 at the admin layer (§46.2); the field name travels in the text
    // because PlatformError::BadRequest has no structured field slot.
    PlatformError::BadRequest(format!("ssh_tunnel.{field}: {why}"))
}

impl SshTunnelConfig {
    /// Validate the shape frozen in §46.2. Pure, so the admin layer can call it
    /// before persisting anything.
    pub fn validate(&self) -> Result<(), PlatformError> {
        self.validate_shape()?;
        self.validate_auth()
    }

    /// Everything except the secret material (§46.2). Callers that keep an
    /// existing secret (update without a new one) still validate the shape.
    pub fn validate_shape(&self) -> Result<(), PlatformError> {
        if self.host.trim().is_empty() {
            return Err(invalid("host", "must not be empty"));
        }
        if self.user.trim().is_empty() {
            return Err(invalid("user", "must not be empty"));
        }
        if self.user.chars().count() > 64 {
            return Err(invalid("user", "must be at most 64 characters"));
        }
        match (&self.host_key_sha256, self.allow_insecure_host_key) {
            (Some(pin), _) => validate_pin(pin)?,
            (None, false) => {
                return Err(invalid(
                    "host_key_sha256",
                    "is required (set PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY=true to opt out)",
                ))
            }
            (None, true) => {}
        }
        if !(1..=MAX_CONNECT_TIMEOUT_SECS).contains(&self.connect_timeout_secs) {
            return Err(invalid(
                "connect_timeout_secs",
                format!("must be 1..={MAX_CONNECT_TIMEOUT_SECS}"),
            ));
        }
        if self.keepalive_secs != 0
            && !(MIN_KEEPALIVE_SECS..=MAX_KEEPALIVE_SECS).contains(&self.keepalive_secs)
        {
            return Err(invalid(
                "keepalive_secs",
                format!("must be 0 or {MIN_KEEPALIVE_SECS}..={MAX_KEEPALIVE_SECS}"),
            ));
        }
        Ok(())
    }

    /// Check the secret material (§46.2).
    pub fn validate_auth(&self) -> Result<(), PlatformError> {
        match &self.auth {
            SshAuth::Password(password) => {
                if password.expose_secret().is_empty() {
                    return Err(invalid("ssh_password", "must not be empty"));
                }
            }
            SshAuth::PrivateKey { key, passphrase } => {
                normalize_private_key(
                    key.expose_secret(),
                    passphrase.as_ref().map(|p| p.expose_secret()),
                )?;
            }
        }
        Ok(())
    }
}

/// Parse a private key (optionally passphrase-protected) and return it as an
/// **unencrypted** OpenSSH PEM.
///
/// Why normalise: the contract allows a passphrase, but the storage has a single
/// secret column (§46.3). We consume the passphrase here and store the key
/// itself, still AES-GCM encrypted under the master key — the passphrase is
/// never persisted, and restoring it later needs no second column.
pub fn normalize_private_key(
    pem: &str,
    passphrase: Option<&str>,
) -> Result<SecretString, PlatformError> {
    use russh::keys::ssh_key::LineEnding;
    let key = decode_secret_key(pem, passphrase)
        .map_err(|e| invalid("ssh_private_key", format!("cannot be parsed: {e}")))?;
    let pem = key
        .to_openssh(LineEnding::LF)
        .map_err(|e| invalid("ssh_private_key", format!("cannot be re-encoded: {e}")))?;
    Ok(SecretString::from(pem.to_string()))
}

/// Shape check for ^SHA256:[A-Za-z0-9+/]{43}$ (§46.2).
fn validate_pin(pin: &str) -> Result<(), PlatformError> {
    let Some(rest) = pin.strip_prefix("SHA256:") else {
        return Err(invalid("host_key_sha256", "must start with SHA256:"));
    };
    if rest.len() != 43
        || !rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
    {
        return Err(invalid(
            "host_key_sha256",
            "must be SHA256: followed by 43 base64 characters",
        ));
    }
    Ok(())
}

/// Observable tunnel state (§46.6 health / metrics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelState {
    Connecting,
    Up,
    Down { reason: String },
}

impl TunnelState {
    fn metric(&self) -> f64 {
        match self {
            Self::Up => 1.0,
            Self::Down { .. } => 0.0,
            Self::Connecting => -1.0,
        }
    }
}

/// A live tunnel. Dropping it aborts the supervisor and releases the listener.
pub struct SshTunnel {
    datasource: String,
    local_addr: std::net::SocketAddr,
    state: Arc<Mutex<TunnelState>>,
    task: JoinHandle<()>,
}

impl fmt::Debug for SshTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshTunnel")
            .field("datasource", &self.datasource)
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        self.task.abort();
        metrics::gauge!(METRIC_STATE, "datasource" => self.datasource.clone()).set(-1.0);
        debug!(datasource = %self.datasource, "ssh tunnel closed");
    }
}

impl SshTunnel {
    /// Loopback address the pools must connect to.
    pub fn local_addr(&self) -> std::net::SocketAddr {
        self.local_addr
    }

    /// Current state snapshot.
    pub async fn state(&self) -> TunnelState {
        self.state.lock().await.clone()
    }
}

/// Open a tunnel: validate, connect+authenticate, bind loopback, start the
/// supervisor. Fails only on the first connection — later outages are handled
/// by the supervisor and reported through SshTunnel::state().
pub async fn open(
    datasource_id: &str,
    cfg: SshTunnelConfig,
    target_host: impl Into<String>,
    target_port: u16,
    max_channels: usize,
) -> Result<Arc<SshTunnel>, PlatformError> {
    cfg.validate()?;
    let target = (target_host.into(), target_port);

    let session = Arc::new(connect_once(datasource_id, &cfg).await?);
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| PlatformError::Internal(format!("cannot bind tunnel listener: {e}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| PlatformError::Internal(format!("cannot read tunnel address: {e}")))?;

    let state = Arc::new(Mutex::new(TunnelState::Up));
    metrics::describe_gauge!(
        METRIC_STATE,
        "SSH tunnel state: 1 up, 0 down, -1 disabled/removed"
    );
    metrics::describe_counter!(
        METRIC_RECONNECTS,
        "SSH tunnel reconnect attempts by outcome (reconnected|failed)"
    );
    metrics::describe_histogram!(
        METRIC_HANDSHAKE_SECONDS,
        "SSH handshake+auth duration in seconds"
    );
    metrics::gauge!(METRIC_STATE, "datasource" => datasource_id.to_string()).set(1.0);

    let permits = Arc::new(Semaphore::new(max_channels.max(1)));
    let task = tokio::spawn(supervise(
        datasource_id.to_string(),
        cfg,
        target,
        listener,
        session,
        state.clone(),
        permits,
    ));
    info!(datasource = %datasource_id, %local_addr, "ssh tunnel opened");

    Ok(Arc::new(SshTunnel {
        datasource: datasource_id.to_string(),
        local_addr,
        state,
        task,
    }))
}

/// Map a jump-host failure to the frozen business code. The cause is logged;
/// data.error.details stays exactly { datasource_id } (§45.2).
fn tunnel_err(datasource_id: &str, why: impl fmt::Display) -> PlatformError {
    warn!(datasource = %datasource_id, error = %why, "ssh tunnel unreachable");
    PlatformError::SshTunnelUnreachable(datasource_id.to_string())
}

struct PinnedHostKey {
    want: Option<String>,
    insecure: bool,
}

impl client::Handler for PinnedHostKey {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let got = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(HashAlg::Sha256).to_string()
            }
            // v1: certificate host keys are not supported (§46.9).
            PublicKeyOrCertificate::Certificate(_) => {
                warn!("ssh tunnel: server presented a certificate host key; rejected");
                return Ok(false);
            }
        };
        match &self.want {
            Some(want) => {
                let ok = &got == want;
                if !ok {
                    warn!(got = %got, want = %want, "ssh tunnel: host key mismatch");
                }
                Ok(ok)
            }
            None => {
                if self.insecure {
                    warn!(got = %got, "ssh tunnel: accepting unpinned host key (insecure mode)");
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }
}

async fn connect_once(
    datasource_id: &str,
    cfg: &SshTunnelConfig,
) -> Result<Handle<PinnedHostKey>, PlatformError> {
    let started = Instant::now();
    // No idle timeout: the tunnel is as idle as the pool is. Liveness comes from
    // keepalives so a half-open TCP connection is detected.
    let keepalive = (cfg.keepalive_secs > 0).then(|| Duration::from_secs(cfg.keepalive_secs));
    let ssh = client::Config {
        inactivity_timeout: None,
        keepalive_interval: keepalive,
        keepalive_max: if keepalive.is_some() { 3 } else { 0 },
        ..Default::default()
    };

    let handler = PinnedHostKey {
        want: cfg.host_key_sha256.clone(),
        insecure: cfg.allow_insecure_host_key,
    };
    let connect = client::connect(Arc::new(ssh), (cfg.host.as_str(), cfg.port), handler);
    let mut session = tokio::time::timeout(Duration::from_secs(cfg.connect_timeout_secs), connect)
        .await
        .map_err(|_| {
            tunnel_err(
                datasource_id,
                format!("connect timed out after {}s", cfg.connect_timeout_secs),
            )
        })?
        .map_err(|e| tunnel_err(datasource_id, format!("handshake failed: {e}")))?;

    let auth = match &cfg.auth {
        SshAuth::Password(password) => session
            .authenticate_password(cfg.user.clone(), password.expose_secret().to_string())
            .await
            .map_err(|e| tunnel_err(datasource_id, format!("password auth failed: {e}")))?,
        SshAuth::PrivateKey { key, passphrase } => {
            let parsed = decode_secret_key(
                key.expose_secret(),
                passphrase.as_ref().map(|p| p.expose_secret()),
            )
            .map_err(|e| tunnel_err(datasource_id, format!("private key unreadable: {e}")))?;
            session
                .authenticate_publickey(
                    cfg.user.clone(),
                    PrivateKeyWithHashAlg::new(Arc::new(parsed), None),
                )
                .await
                .map_err(|e| tunnel_err(datasource_id, format!("public-key auth failed: {e}")))?
        }
    };

    if !auth.success() {
        return Err(tunnel_err(datasource_id, "authentication rejected"));
    }

    metrics::histogram!(METRIC_HANDSHAKE_SECONDS, "datasource" => datasource_id.to_string())
        .record(started.elapsed().as_secs_f64());
    Ok(session)
}

/// Accept loop + reconnect supervisor. Owns the listener for the tunnel whole
/// lifetime, so the loopback port never changes under a live pool.
async fn supervise(
    datasource_id: String,
    cfg: SshTunnelConfig,
    target: (String, u16),
    listener: TcpListener,
    mut session: Arc<Handle<PinnedHostKey>>,
    state: Arc<Mutex<TunnelState>>,
    permits: Arc<Semaphore>,
) {
    let mut failures = 0u32;

    loop {
        if session.is_closed() {
            set_state(
                &state,
                &datasource_id,
                TunnelState::Down {
                    reason: "session closed".into(),
                },
            )
            .await;

            loop {
                let delay = reconnect_backoff(failures);
                tokio::time::sleep(Duration::from_secs(delay)).await;
                match connect_once(&datasource_id, &cfg).await {
                    Ok(fresh) => {
                        session = Arc::new(fresh);
                        failures = 0;
                        set_state(&state, &datasource_id, TunnelState::Up).await;
                        metrics::counter!(
                            METRIC_RECONNECTS,
                            "datasource" => datasource_id.clone(),
                            "outcome" => "reconnected"
                        )
                        .increment(1);
                        info!(datasource = %datasource_id, "ssh tunnel reconnected");
                        break;
                    }
                    Err(_) => {
                        // The cause is already logged by tunnel_err.
                        failures += 1;
                        metrics::counter!(
                            METRIC_RECONNECTS,
                            "datasource" => datasource_id.clone(),
                            "outcome" => "failed"
                        )
                        .increment(1);
                        if failures >= FAILURES_BEFORE_DOWN {
                            set_state(
                                &state,
                                &datasource_id,
                                TunnelState::Down {
                                    reason: format!("{failures} consecutive failures"),
                                },
                            )
                            .await;
                        }
                    }
                }
            }
        }

        match tokio::time::timeout(ACCEPT_TICK, listener.accept()).await {
            Ok(Ok((socket, _peer))) => {
                // Dropping the socket when the channel cannot be opened is
                // correct: the pool sees EOF and retries instead of hanging.
                spawn_forward(
                    datasource_id.clone(),
                    session.clone(),
                    socket,
                    target.clone(),
                    permits.clone(),
                );
            }
            Ok(Err(e)) => {
                warn!(datasource = %datasource_id, error = %e, "ssh tunnel accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(_) => {}
        }
    }
}

fn spawn_forward(
    datasource_id: String,
    session: Arc<Handle<PinnedHostKey>>,
    mut socket: TcpStream,
    target: (String, u16),
    permits: Arc<Semaphore>,
) {
    tokio::spawn(async move {
        let Ok(_permit) = permits.clone().try_acquire_owned() else {
            warn!(datasource = %datasource_id, "ssh tunnel channel limit reached");
            return;
        };
        match session
            .channel_open_direct_tcpip(target.0, target.1 as u32, "127.0.0.1", 0)
            .await
        {
            Ok(channel) => {
                let mut stream = channel.into_stream();
                if let Err(e) = copy_bidirectional(&mut socket, &mut stream).await {
                    debug!(datasource = %datasource_id, error = %e, "ssh tunnel stream ended");
                }
            }
            Err(e) => {
                warn!(datasource = %datasource_id, error = %e, "ssh direct-tcpip refused");
            }
        }
    });
}

async fn set_state(state: &Arc<Mutex<TunnelState>>, datasource_id: &str, next: TunnelState) {
    metrics::gauge!(METRIC_STATE, "datasource" => datasource_id.to_string()).set(next.metric());
    *state.lock().await = next;
}

/// Fixed-step, capped backoff (§14.1 #16): 1, 2, 5, 10, 10, ...
pub fn reconnect_backoff(failures: u32) -> u64 {
    let idx = (failures as usize).min(RECONNECT_BACKOFF_SECS.len() - 1);
    RECONNECT_BACKOFF_SECS[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SshTunnelConfig {
        SshTunnelConfig {
            host: "bastion.example.com".into(),
            port: 22,
            user: "gateway".into(),
            auth: SshAuth::Password(SecretString::from("pw".to_string())),
            host_key_sha256: Some("SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho".into()),
            connect_timeout_secs: 10,
            keepalive_secs: 30,
            allow_insecure_host_key: false,
        }
    }

    #[test]
    fn accepts_a_well_formed_config() {
        cfg().validate().expect("valid");
    }

    #[test]
    fn rejects_bad_hosts_and_users() {
        let mut c = cfg();
        c.host = "  ".into();
        assert!(matches!(c.validate(), Err(PlatformError::BadRequest(m)) if m.contains("host")));

        let mut c = cfg();
        c.user = "x".repeat(65);
        assert!(matches!(c.validate(), Err(PlatformError::BadRequest(m)) if m.contains("user")));
    }

    #[test]
    fn requires_a_pin_unless_insecure_mode_is_on() {
        let mut c = cfg();
        c.host_key_sha256 = None;
        let err = c.validate().unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(ref m) if m.contains("host_key_sha256")));

        c.allow_insecure_host_key = true;
        c.validate().expect("insecure mode allows an absent pin");
    }

    #[test]
    fn pin_shape_is_frozen() {
        for bad in [
            "6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho",
            "SHA256:short",
            "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5h=",
            "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5h!",
        ] {
            let mut c = cfg();
            c.host_key_sha256 = Some(bad.into());
            assert!(c.validate().is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn timeout_and_keepalive_bounds_are_enforced() {
        let mut c = cfg();
        c.connect_timeout_secs = 0;
        assert!(c.validate().is_err());
        c.connect_timeout_secs = MAX_CONNECT_TIMEOUT_SECS + 1;
        assert!(c.validate().is_err());

        let mut c = cfg();
        c.keepalive_secs = 0;
        c.validate().expect("0 disables keepalive");
        c.keepalive_secs = 5;
        assert!(c.validate().is_err());
        c.keepalive_secs = MAX_KEEPALIVE_SECS + 1;
        assert!(c.validate().is_err());
    }

    #[test]
    fn empty_password_and_broken_key_are_rejected() {
        let mut c = cfg();
        c.auth = SshAuth::Password(SecretString::from(String::new()));
        assert!(
            matches!(c.validate(), Err(PlatformError::BadRequest(m)) if m.contains("ssh_password"))
        );

        let mut c = cfg();
        c.auth = SshAuth::PrivateKey {
            key: SecretString::from("not a key".to_string()),
            passphrase: None,
        };
        assert!(matches!(
            c.validate(),
            Err(PlatformError::BadRequest(m)) if m.contains("ssh_private_key")
        ));
    }

    #[test]
    fn backoff_is_fixed_and_capped() {
        assert_eq!(reconnect_backoff(0), 1);
        assert_eq!(reconnect_backoff(1), 2);
        assert_eq!(reconnect_backoff(2), 5);
        assert_eq!(reconnect_backoff(3), 10);
        assert_eq!(reconnect_backoff(50), 10);
        assert_eq!(reconnect_backoff(u32::MAX), 10);
    }

    #[test]
    fn debug_output_never_leaks_secrets() {
        let c = cfg();
        let text = format!("{c:?}");
        assert!(!text.contains("pw"), "password leaked: {text}");
        assert!(text.contains("<redacted>"));
    }
}
