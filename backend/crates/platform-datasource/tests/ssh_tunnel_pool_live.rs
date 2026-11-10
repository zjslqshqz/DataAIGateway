//! S5 live harness: pool-level behaviour over a real jump host (interfaces §46).
//!
//! Ignored by default; needs a disposable sshd and a reachable PostgreSQL:
//!
//! ```text
//! SSH_TUNNEL_HOST=host.docker.internal SSH_TUNNEL_PORT=2222 \
//! SSH_TUNNEL_USER=spike SSH_TUNNEL_PASSWORD=spikepass \
//! SSH_TUNNEL_PIN=SHA256:... SSH_TUNNEL_TARGET_HOST=<pg ip> SSH_TUNNEL_TARGET_PORT=5432 \
//!   cargo test -p platform-datasource --test ssh_tunnel_pool_live -- --ignored --test-threads=1
//! ```
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_core::{DatabaseType, PlatformError};
use platform_datasource::{
    fingerprint, tunnel, CompositeResolver, CredentialCipher, CredentialRef, DataSourceRegistry,
    DataSourceSpec, EnvResolver, MasterKey, PoolConfig, RegistryOptions, SshAuthKind,
    SshTunnelSpec, SSH_SECRET_SCOPE,
};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is required for this ignored test"))
}

fn cipher() -> CredentialCipher {
    CredentialCipher::new(MasterKey::from_base64(&STANDARD.encode([9u8; 32])).expect("key"))
}

fn options() -> RegistryOptions {
    RegistryOptions {
        allow_ssh_tunnel: true,
        allow_insecure_ssh_host_key: false,
    }
}

/// Build a spec whose pools must go through the jump host.
fn tunneled_spec(id: &str, ssh_password: &str) -> (DataSourceSpec, CompositeResolver) {
    let cipher = cipher();
    let secret = cipher
        .encrypt_scoped(SSH_SECRET_SCOPE, id, ssh_password)
        .expect("encrypt ssh secret");
    let mut spec = DataSourceSpec::new(
        id,
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Inline {
            value: std::env::var("SSH_TUNNEL_DB_PASSWORD").unwrap_or_else(|_| "postgres".into()),
        },
    );
    spec.host = Some(env("SSH_TUNNEL_TARGET_HOST"));
    spec.port = Some(env("SSH_TUNNEL_TARGET_PORT").parse().unwrap());
    spec.database = Some(std::env::var("SSH_TUNNEL_DB_NAME").unwrap_or_else(|_| "platform".into()));
    spec.username = Some(std::env::var("SSH_TUNNEL_DB_USER").unwrap_or_else(|_| "postgres".into()));
    spec.pool = PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 3,
    };
    spec.ssh_tunnel = Some(SshTunnelSpec {
        host: env("SSH_TUNNEL_HOST"),
        port: env("SSH_TUNNEL_PORT").parse().unwrap(),
        user: env("SSH_TUNNEL_USER"),
        auth: SshAuthKind::Password,
        secret,
        host_key_sha256: Some(env("SSH_TUNNEL_PIN")),
        connect_timeout_secs: 10,
        keepalive_secs: 30,
    });
    let resolver = CompositeResolver::new(EnvResolver, None, None, true).with_cipher(cipher);
    (spec, resolver)
}

/// S5: the pool must recover on its own after the jump host restarts. The
/// orchestrator restarts sshd inside the sleep window; the local port must not
/// change, so the pool never re-resolves its target.
#[tokio::test]
#[ignore = "requires a live sshd that the orchestrator restarts"]
async fn pool_recovers_when_jump_host_restarts() {
    let id = format!("s5-{}", std::process::id());
    let (spec, resolver) = tunneled_spec(&id, &env("SSH_TUNNEL_PASSWORD"));
    let registry = DataSourceRegistry::new();
    let expected = fingerprint(&spec, None);
    let handle = registry
        .register_from_spec_with_fingerprint(&spec, &resolver, expected, None, &options())
        .await
        .expect("tunneled pool builds");
    handle.adapter().ping().await.expect("ping before restart");
    let addr = handle.tunnel().expect("tunnel").local_addr();

    tokio::time::sleep(Duration::from_secs(5)).await;

    let mut recovered = false;
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if handle.adapter().ping().await.is_ok() {
            recovered = true;
            break;
        }
    }
    assert!(
        recovered,
        "pool did not recover after the jump host restart"
    );
    assert_eq!(
        handle.tunnel().expect("tunnel").local_addr(),
        addr,
        "the loopback port must stay stable across reconnects"
    );
}

/// S5: an SSH auth failure is a tunnel error (502, retryable), never a
/// database error — the two layers must stay distinguishable (§46.6).
#[tokio::test]
#[ignore = "requires a live sshd"]
async fn wrong_ssh_password_is_a_tunnel_error() {
    let id = format!("s5bad-{}", std::process::id());
    let (spec, resolver) = tunneled_spec(&id, "definitely-not-the-password");
    let registry = DataSourceRegistry::new();
    let expected = fingerprint(&spec, None);
    let err = registry
        .register_from_spec_with_fingerprint(&spec, &resolver, expected, None, &options())
        .await
        .expect_err("auth must fail");
    assert!(
        matches!(err, PlatformError::SshTunnelUnreachable(_)),
        "expected a tunnel error, got {err:?}"
    );
    assert_eq!(err.http_status(), 502);
}

/// S5: the per-tunnel channel cap is real. With one permit, a second
/// connection is accepted and immediately closed (EOF), so the pool retries
/// instead of hanging.
#[tokio::test]
#[ignore = "requires a live sshd"]
async fn channel_cap_closes_extra_connections() {
    let cfg = tunnel::SshTunnelConfig {
        host: env("SSH_TUNNEL_HOST"),
        port: env("SSH_TUNNEL_PORT").parse().unwrap(),
        user: env("SSH_TUNNEL_USER"),
        auth: tunnel::SshAuth::Password(SecretString::from(env("SSH_TUNNEL_PASSWORD"))),
        host_key_sha256: Some(env("SSH_TUNNEL_PIN")),
        connect_timeout_secs: 10,
        keepalive_secs: 30,
        allow_insecure_host_key: false,
    };
    let tunnel = tunnel::open(
        "s5-cap",
        cfg,
        env("SSH_TUNNEL_TARGET_HOST"),
        env("SSH_TUNNEL_TARGET_PORT").parse().unwrap(),
        1,
    )
    .await
    .expect("tunnel opens");

    let mut first = TcpStream::connect(tunnel.local_addr())
        .await
        .expect("first dial");
    first
        .write_all(&[0, 0, 0, 8, 4, 210, 22, 47])
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    let n = first.read(&mut byte).await.expect("first reply");
    assert_eq!(n, 1, "expected one byte from Postgres");
    assert!(byte[0] == b'N' || byte[0] == b'S');

    // Second connection: no permit left, so the tunnel closes it at once.
    let mut second = TcpStream::connect(tunnel.local_addr())
        .await
        .expect("second dial");
    let _ = second.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await;
    let read = tokio::time::timeout(Duration::from_secs(3), second.read(&mut byte)).await;
    match read {
        Ok(Ok(0)) => {}  // EOF — exactly the behaviour we want
        Ok(Err(_)) => {} // reset is fine too
        Ok(Ok(n)) => panic!("second connection unexpectedly got {n} byte(s)"),
        Err(_) => panic!("second connection hung instead of being closed"),
    }
    drop(first);
}

/// S5 补充：隧道进入 Down 后，健康检查必须短路成 ssh_tunnel: …（不再白等 DB 超时）。
///
/// Down 在会话断开时**立即**置位（10 次失败只用于细化 reason），用例本身只需几秒；
/// 编排方在测试开始 3s 后停掉 sshd、结束后再启动。
#[tokio::test]
#[ignore = "requires a live sshd that the orchestrator stops"]
async fn health_short_circuits_when_tunnel_is_down() {
    let id = format!("s5down-{}", std::process::id());
    let (spec, resolver) = tunneled_spec(&id, &env("SSH_TUNNEL_PASSWORD"));
    let registry = DataSourceRegistry::new();
    let expected = fingerprint(&spec, None);
    let handle = registry
        .register_from_spec_with_fingerprint(&spec, &resolver, expected, None, &options())
        .await
        .expect("tunneled pool builds");
    assert_eq!(
        handle.tunnel().expect("tunnel").state().await,
        tunnel::TunnelState::Up
    );

    // 编排窗口：从这里开始 sshd 会被停掉。
    tokio::time::sleep(Duration::from_secs(5)).await;

    let mut down = None;
    for _ in 0..60 {
        let report = registry.health_check(&id).await.expect("health");
        if let Some(err) = report.error.as_deref() {
            if err.starts_with("ssh_tunnel:") {
                down = Some(err.to_string());
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let err = down.expect("tunnel never reported Down via health_check");
    assert!(
        err.contains("ssh_tunnel:"),
        "unexpected health error: {err}"
    );
    let state = handle.tunnel().expect("tunnel").state().await;
    assert!(
        matches!(state, tunnel::TunnelState::Down { .. }),
        "state should be Down, got {state:?}"
    );
}
