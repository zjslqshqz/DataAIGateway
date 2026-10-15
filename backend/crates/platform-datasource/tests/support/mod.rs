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

#![allow(dead_code)]

use testcontainers::{ContainerAsync, Image};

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
