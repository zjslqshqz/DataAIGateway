//! B3 — MySQL statement timeout must actually cancel the query (§32).
//!
//! Docker is required, so the tests are `#[ignore]`d by default:
//! `cargo test -p platform-datasource --test statement_timeout_containers -- --ignored`.
//!
//! The regression this guards is subtle: the adapter wraps SELECTs in a derived
//! table so it can attach `MAX_EXECUTION_TIME`. The old fallback re-ran **any**
//! failing statement raw — including the timeout error 3024 — which silently
//! removed the timeout and let the query run to completion.

mod support;

use std::time::{Duration, Instant};

use platform_core::DatabaseType;
use platform_datasource::{
    CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig, QueryLimits,
};
use support::{host_of, with_optional_port};
use testcontainers_modules::mysql::Mysql;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

/// Build a MySQL-backed handle with an explicit per-statement timeout.
async fn adapter(
    host: &str,
    port: u16,
    timeout_secs: u64,
) -> platform_datasource::DataSourceHandle {
    std::env::set_var("DS_B3_MYSQL_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql-b3",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_B3_MYSQL_PW".into(),
        },
    );
    spec.host = Some(host.to_string());
    spec.port = Some(port);
    spec.database = Some("test".into());
    spec.username = Some("root".into());
    spec.pool = PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    };
    spec.statement_timeout_secs = timeout_secs;
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register mysql")
}

#[tokio::test]
#[ignore = "needs Docker (MySQL container)"]
async fn mysql_statement_timeout_cancels_slow_select() {
    let container =
        with_optional_port(Mysql::default(), 3306, "PLATFORM_TESTCONTAINERS_MYSQL_PORT")
            .start()
            .await
            .expect("start mysql");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(3306)
        .await
        .expect("mysql port");
    let handle = adapter(&host, port, 1).await;

    let started = Instant::now();
    let outcome = handle
        .adapter()
        .execute_readonly("SELECT SLEEP(5)", QueryLimits::default())
        .await;
    let elapsed = started.elapsed();

    assert!(
        outcome.is_err(),
        "a 5s query with a 1s statement timeout must fail"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "the timeout must cancel server-side, not wait for the query: {elapsed:?}"
    );
}

#[tokio::test]
#[ignore = "needs Docker (MySQL container)"]
async fn mysql_non_select_statement_still_runs() {
    let container =
        with_optional_port(Mysql::default(), 3306, "PLATFORM_TESTCONTAINERS_MYSQL_PORT")
            .start()
            .await
            .expect("start mysql");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(3306)
        .await
        .expect("mysql port");
    let handle = adapter(&host, port, 1).await;

    // SHOW cannot be a derived table; the raw path must still serve it (§32.2).
    let result = handle
        .adapter()
        .execute_readonly("SHOW TABLES", QueryLimits::default())
        .await;
    assert!(
        result.is_ok(),
        "SHOW TABLES must still work through the raw path: {result:?}"
    );
}
