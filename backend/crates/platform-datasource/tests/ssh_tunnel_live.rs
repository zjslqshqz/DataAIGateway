//! Live SSH tunnel check (interfaces §46, S2).
//!
//! Ignored by default: it needs a real jump host and a reachable TCP target.
//! Run it against the disposable sshd container described in
//! docs/spike-ssh-tunnel.md §7:
//!
//! ```text
//! SSH_TUNNEL_HOST=host.docker.internal SSH_TUNNEL_PORT=2222 \
//! SSH_TUNNEL_USER=spike SSH_TUNNEL_PASSWORD=spikepass \
//! SSH_TUNNEL_PIN=SHA256:... SSH_TUNNEL_TARGET_HOST=<pg ip> SSH_TUNNEL_TARGET_PORT=5432 \
//!   cargo test -p platform-datasource --test ssh_tunnel_live -- --ignored
//! ```
use std::time::Duration;

use platform_core::PlatformError;
use platform_datasource::tunnel::{open, SshAuth, SshTunnelConfig, TunnelState};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is required for this ignored test"))
}

fn config() -> (SshTunnelConfig, String, u16) {
    let cfg = SshTunnelConfig {
        host: env("SSH_TUNNEL_HOST"),
        port: env("SSH_TUNNEL_PORT").parse().unwrap(),
        user: env("SSH_TUNNEL_USER"),
        auth: SshAuth::Password(SecretString::from(env("SSH_TUNNEL_PASSWORD"))),
        host_key_sha256: Some(env("SSH_TUNNEL_PIN")),
        connect_timeout_secs: 10,
        keepalive_secs: 30,
        allow_insecure_host_key: false,
    };
    (
        cfg,
        env("SSH_TUNNEL_TARGET_HOST"),
        env("SSH_TUNNEL_TARGET_PORT").parse().unwrap(),
    )
}

/// Postgres SSLRequest: length 8 + magic 80877103. A reachable PG answers
/// exactly one byte, 'N' (no TLS) or 'S' (TLS) — proof that bytes crossed the
/// SSH channel in both directions.
async fn postgres_ssl_request(addr: std::net::SocketAddr) -> u8 {
    let mut stream = TcpStream::connect(addr).await.expect("connect to tunnel");
    stream
        .write_all(&[0, 0, 0, 8, 4, 210, 22, 47])
        .await
        .expect("write ssl request");
    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
        .await
        .expect("read timeout")
        .expect("read reply");
    assert_eq!(n, 1, "expected exactly one byte from Postgres");
    byte[0]
}

#[tokio::test]
#[ignore = "requires a live sshd (SSH_TUNNEL_* env)"]
async fn tunnel_forwards_bytes_to_the_target() {
    let (cfg, target_host, target_port) = config();
    let tunnel = open("ds-live", cfg, target_host, target_port, 8)
        .await
        .expect("tunnel opens");
    assert_eq!(tunnel.state().await, TunnelState::Up);

    let reply = postgres_ssl_request(tunnel.local_addr()).await;
    assert!(
        reply == b'N' || reply == b'S',
        "unexpected Postgres reply: {reply}"
    );
}

#[tokio::test]
#[ignore = "requires a live sshd (SSH_TUNNEL_* env)"]
async fn wrong_host_key_pin_is_refused() {
    let (mut cfg, target_host, target_port) = config();
    // Same shape as a real pin, wrong value: handshake must be rejected.
    cfg.host_key_sha256 = Some("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into());
    let err = open("ds-live", cfg, target_host, target_port, 8)
        .await
        .expect_err("mismatched pin must fail");
    assert!(
        matches!(err, PlatformError::SshTunnelUnreachable(ref id) if id == "ds-live"),
        "unexpected error: {err:?}"
    );
}

/// Reconnect path (§5.4): the jump host restarts mid-flight; the supervisor must
/// notice the dead session, reconnect on the fixed backoff and serve again
/// without the local port changing.
#[tokio::test]
#[ignore = "requires a live sshd that the orchestrator restarts"]
async fn tunnel_recovers_after_jump_host_restart() {
    let (cfg, target_host, target_port) = config();
    let tunnel = open("ds-live", cfg, target_host, target_port, 8)
        .await
        .expect("tunnel opens");
    let addr = tunnel.local_addr();
    assert_eq!(tunnel.state().await, TunnelState::Up);

    // Orchestrator restarts the jump host inside this window.
    tokio::time::sleep(Duration::from_secs(5)).await;

    let mut recovered = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if try_postgres_ssl_request(addr).await.is_ok() {
            recovered = true;
            break;
        }
    }
    assert!(
        recovered,
        "tunnel did not recover; state={:?}",
        tunnel.state().await
    );
    // Same local port throughout: a pool never has to re-resolve.
    assert_eq!(tunnel.local_addr(), addr);
}

async fn try_postgres_ssl_request(addr: std::net::SocketAddr) -> Result<u8, std::io::Error> {
    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connect"))??;
    stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await?;
    let mut byte = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(3), stream.read(&mut byte))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "read"))??;
    Ok(byte[0])
}

/// S3 end-to-end: a data source whose spec carries an SSH tunnel must reach
/// Postgres **through** the jump host — the registry opens the tunnel, both
/// pools point at loopback, and health reports the tunnel layer.
#[tokio::test]
#[ignore = "requires a live sshd (SSH_TUNNEL_* env) and a reachable PG"]
async fn registry_reaches_postgres_through_the_tunnel() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use platform_core::DatabaseType;
    use platform_datasource::{
        fingerprint, CompositeResolver, CredentialCipher, CredentialRef, DataSourceRegistry,
        DataSourceSpec, MasterKey, PoolConfig, RegistryOptions, SshAuthKind, SshTunnelSpec,
        SSH_SECRET_SCOPE,
    };
    use secrecy::ExposeSecret;

    let (ssh, target_host, target_port) = config();
    let ssh_password = match &ssh.auth {
        SshAuth::Password(p) => p.expose_secret().to_string(),
        SshAuth::PrivateKey { .. } => panic!("this test uses password auth"),
    };

    let cipher = CredentialCipher::new(
        MasterKey::from_base64(&STANDARD.encode([7u8; 32])).expect("test key"),
    );
    let ssh_secret = cipher
        .encrypt_scoped(SSH_SECRET_SCOPE, "ds-live", &ssh_password)
        .expect("encrypt ssh secret");
    let resolver = CompositeResolver::new(
        platform_datasource::EnvResolver,
        None,
        None,
        true, // inline DB password for the local test
    )
    .with_cipher(cipher);

    let mut spec = DataSourceSpec::new(
        "ds-live",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Inline {
            value: std::env::var("SSH_TUNNEL_DB_PASSWORD").unwrap_or_else(|_| "postgres".into()),
        },
    );
    spec.name = "live".into();
    spec.host = Some(target_host);
    spec.port = Some(target_port);
    spec.database = Some(std::env::var("SSH_TUNNEL_DB_NAME").unwrap_or_else(|_| "platform".into()));
    spec.username = Some(std::env::var("SSH_TUNNEL_DB_USER").unwrap_or_else(|_| "postgres".into()));
    spec.pool = PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    };
    spec.ssh_tunnel = Some(SshTunnelSpec {
        host: ssh.host,
        port: ssh.port,
        user: ssh.user,
        auth: SshAuthKind::Password,
        secret: ssh_secret,
        host_key_sha256: ssh.host_key_sha256,
        connect_timeout_secs: ssh.connect_timeout_secs,
        keepalive_secs: ssh.keepalive_secs,
    });

    let registry = DataSourceRegistry::new();
    let expected = fingerprint(&spec, None);
    let handle = registry
        .register_from_spec_with_fingerprint(
            &spec,
            &resolver,
            expected,
            None,
            &RegistryOptions {
                allow_ssh_tunnel: true,
                allow_insecure_ssh_host_key: false,
            },
        )
        .await
        .expect("registry builds a tunneled pool");

    assert!(handle.tunnel().is_some(), "handle must carry the tunnel");
    assert_eq!(handle.tunnel().unwrap().state().await, TunnelState::Up);
    handle
        .adapter()
        .ping()
        .await
        .expect("ping through the tunnel");

    let health = registry.health_check("ds-live").await.expect("health");
    assert_eq!(health.status, platform_core::HealthStatus::Healthy);
}
