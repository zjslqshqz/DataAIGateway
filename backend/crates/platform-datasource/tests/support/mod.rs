//! Shared helpers for the Docker-backed data-source integration tests.
//!
//! These tests spin real PostgreSQL / MySQL containers with `testcontainers`
//! (C2 / C3). Cached fixture for every one of them is the **host** the container
//! is reachable on, which is *not* always `127.0.0.1`:
//!
//! * daemon on the same host  → `localhost`
//! * Docker-in-Docker / a `DOCKER_HOST=tcp://…` daemon → that daemon's host
//! * test process itself in a container → the daemon's bridge gateway
//!
//! `testcontainers` resolves this via [`ContainerAsync::get_host`]
//! (`get_host` → `docker_hostname()`). Note: `testcontainers` **0.27.3 does not
//! support** a `TESTCONTAINERS_HOST_OVERRIDE` env. When `get_host()` returns an
//! address this process cannot reach — e.g. the bridge gateway `172.x` under
//! Docker-in-Docker — set `PLATFORM_TESTCONTAINERS_HOST` to a reachable host; it
//! takes precedence and is returned verbatim (`docs/progress.md` §7.5).
//!
//! The *port* is a second constraint: some hosts only route a **whitelist** of
//! host ports, so a randomly-published port is unreachable however correct the
//! host is. The CNB runner is one (`docs/local-dev.md` §10.1) — the symptom is
//! `PoolTimedOut` connecting to the seed, or a Vault `StartupTimeout`. Set the
//! per-fixture `PLATFORM_TESTCONTAINERS_*_PORT` vars to publish on a whitelisted
//! port instead; see [`with_optional_port`].

#![allow(dead_code)]

use testcontainers::core::IntoContainerPort;
use testcontainers::{ContainerAsync, ContainerRequest, Image, ImageExt};

/// Explicit host override from `PLATFORM_TESTCONTAINERS_HOST`, if set and
/// non-empty. Used where `get_host()` resolves an unreachable address.
pub fn host_override() -> Option<String> {
    std::env::var("PLATFORM_TESTCONTAINERS_HOST")
        .ok()
        .filter(|h| !h.trim().is_empty())
}

/// The address a started container is reachable on from this test process,
/// suitable for embedding in a connection URL.
///
/// Prefers `PLATFORM_TESTCONTAINERS_HOST` (verbatim) when set; otherwise falls
/// back to `testcontainers`' own resolution ([`ContainerAsync::get_host`]).
pub async fn host_of<I: Image>(container: &ContainerAsync<I>) -> String {
    if let Some(host) = host_override() {
        return host;
    }
    container
        .get_host()
        .await
        .expect("testcontainers should resolve a container host")
        .to_string()
}

/// Fixed host port from `env` (e.g. `PLATFORM_TESTCONTAINERS_PG_PORT`), if set
/// to a valid port number. `None` → publish on a random port.
fn fixed_host_port(env: &str) -> Option<u16> {
    std::env::var(env).ok()?.trim().parse().ok()
}

/// A start-ready request for `image` that publishes `container_port`.
///
/// When the `env` variable is set, the fixture is published on that **fixed**
/// host port; otherwise the port stays random. Pin the port where only a
/// whitelist of host ports is routed (the CNB runner — `docs/local-dev.md`
/// §10.1): a randomly-published port is unreachable there, so every fixture
/// fails at the seed connection (`PoolTimedOut`) or Vault `StartupTimeout`,
/// even though the container itself starts fine.
pub fn with_optional_port<I: Image>(
    image: I,
    container_port: u16,
    env: &str,
) -> ContainerRequest<I> {
    with_optional_port_request(image.into(), container_port, env)
}

/// Same as [`with_optional_port`], for callers that already built a
/// [`ContainerRequest`] — e.g. to pin an image tag with `with_tag`.
pub fn with_optional_port_request<I: Image>(
    request: ContainerRequest<I>,
    container_port: u16,
    env: &str,
) -> ContainerRequest<I> {
    match fixed_host_port(env) {
        Some(host_port) => request.with_mapped_port(host_port, container_port.tcp()),
        None => request,
    }
}
