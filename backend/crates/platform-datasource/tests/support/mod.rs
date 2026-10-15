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
//! `testcontainers` resolves this (and honours `TESTCONTAINERS_HOST_OVERRIDE`)
//! through [`ContainerAsync::get_host`]; hard-coding `127.0.0.1` is what made
//! the suites unrunnable outside a same-host daemon (`docs/progress.md` §7.5).

#![allow(dead_code)]

use testcontainers::{ContainerAsync, Image};

/// The address a started container is reachable on from this test process,
/// suitable for embedding in a connection URL.
pub async fn host_of<I: Image>(container: &ContainerAsync<I>) -> String {
    container
        .get_host()
        .await
        .expect("testcontainers should resolve a container host")
        .to_string()
}
