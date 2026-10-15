//! BE-14 acceptance: the Vault resolver reads the *named key* from a KV v2
//! secret (Docker required, `#[ignore]`d by default).
//!
//! Run with: `cargo test -p platform-datasource --test vault -- --ignored`

mod support;

use std::time::Duration;

use hashicorp_vault::client::HttpVerb;
use platform_core::PlatformError;
use platform_datasource::{CredentialRef, CredentialResolver, VaultResolver};
use secrecy::ExposeSecret;
use support::with_optional_port;
use testcontainers::core::{Healthcheck, WaitFor};
use testcontainers::ImageExt;
use testcontainers_modules::hashicorp_vault::HashicorpVault;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

const TOKEN: &str = "myroot";

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn reads_named_key_from_kv_v2_secret() {
    // The module's default readiness probe is an HTTP GET against
    // `container.get_host()`, which resolves to the Docker bridge gateway under
    // DinD and is unreachable from this process (`StartupTimeout`) — the same
    // reachability gap `host_of` works around for the connection URL. Probe the
    // API from *inside* the container instead, so readiness is host-independent.
    let container = with_optional_port(
        HashicorpVault::default(),
        8200,
        "PLATFORM_TESTCONTAINERS_VAULT_PORT",
    )
    .with_health_check(
        Healthcheck::cmd_shell(
            "wget -q -O /dev/null http://127.0.0.1:8200/v1/sys/health || exit 1",
        )
        .with_interval(Duration::from_secs(1))
        .with_timeout(Duration::from_secs(1))
        .with_retries(30)
        .with_start_period(Duration::from_secs(1)),
    )
    .with_ready_conditions(vec![WaitFor::healthcheck()])
    .start()
    .await
    .expect("start vault");
    let port = container
        .get_host_port_ipv4(8200)
        .await
        .expect("vault port");
    let addr = format!("http://127.0.0.1:{port}");

    // Seed a KV v2 secret whose password lives under a non-`value` key.
    // `hashicorp_vault::Client` is synchronous (reqwest::blocking) and owns a
    // runtime; constructing/dropping it inside the async test runtime panics with
    // "Cannot drop a runtime in a context where blocking is not allowed". Keep the
    // whole seed step on a blocking thread, mirroring `VaultResolver::resolve`.
    let seed_addr = addr.clone();
    tokio::task::spawn_blocking(move || {
        let client = hashicorp_vault::Client::new(seed_addr.as_str(), TOKEN).expect("vault client");
        client
            .call_endpoint::<serde_json::Value>(
                HttpVerb::POST,
                "secret/data/pg",
                None,
                Some(r#"{"data":{"password":"hunter2","user":"app"}}"#),
            )
            .expect("write kv v2 secret");
    })
    .await
    .expect("vault seed task");

    let resolver = VaultResolver::new(addr, TOKEN);
    let secret = resolver
        .resolve(&CredentialRef::Vault {
            path: "pg".into(),
            key: "password".into(),
        })
        .await
        .expect("resolve password");
    assert_eq!(secret.expose_secret(), "hunter2");

    // A wrong key must be reported, not silently fall back to another field.
    let err = resolver
        .resolve(&CredentialRef::Vault {
            path: "pg".into(),
            key: "missing".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(err, PlatformError::CredentialNotFound(_)));
}
