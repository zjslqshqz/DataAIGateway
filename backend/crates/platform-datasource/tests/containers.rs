//! BE-02 acceptance: build real connection pools against PostgreSQL and MySQL
//! containers and drive `list_tables` through the adapter.
//!
//! Docker is required, so these are `#[ignore]`d by default. Run them with:
//! `cargo test -p platform-datasource --test containers -- --ignored`.
//!
//! The container is reached through [`host_of`] rather than a hard-coded
//! `127.0.0.1`, so the suite also passes when the Docker daemon is remote
//! (Docker-in-Docker, a `tcp://` `DOCKER_HOST`, or a containerised test run).

mod support;

use platform_core::{DatabaseType, HealthStatus, PlatformError};
use platform_datasource::{
    CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig,
};
use support::{host_of, with_optional_port};
use testcontainers_modules::mysql::Mysql;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

fn pool_config() -> PoolConfig {
    PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    }
}

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn postgres_builds_pool_and_lists_tables() {
    let container =
        with_optional_port(Postgres::default(), 5432, "PLATFORM_TESTCONTAINERS_PG_PORT")
            .start()
            .await
            .expect("start postgres");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("postgres port");

    // Seed a table out of band so `list_tables` has something to return.
    let admin_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    sqlx::query("CREATE TABLE seeded (id INT PRIMARY KEY, name TEXT)")
        .execute(&pool)
        .await
        .expect("create table");

    std::env::set_var("DS_TEST_PG_PW", "postgres");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "pg",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Env {
            var: "DS_TEST_PG_PW".into(),
        },
    );
    spec.host = Some(host);
    spec.port = Some(port);
    spec.database = Some("postgres".into());
    spec.username = Some("postgres".into());
    spec.pool = pool_config();

    let handle = registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register postgres");
    assert_eq!(handle.db_type(), DatabaseType::Postgres);

    let tables = handle
        .adapter()
        .list_tables(Some("public"))
        .await
        .expect("list tables");
    assert!(
        tables.iter().any(|t| t.name == "seeded"),
        "seeded table missing"
    );

    let report = registry.health_check("pg").await.expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
    assert!(report.latency_ms.is_some());
}

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn mysql_builds_pool_and_lists_tables() {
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

    // MySQL module default: root user, empty password, database `test`.
    let admin_url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    sqlx::query("CREATE TABLE seeded (id INT PRIMARY KEY, name VARCHAR(64))")
        .execute(&pool)
        .await
        .expect("create table");

    std::env::set_var("DS_TEST_MYSQL_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_TEST_MYSQL_PW".into(),
        },
    );
    spec.host = Some(host);
    spec.port = Some(port);
    spec.database = Some("test".into());
    spec.username = Some("root".into());
    spec.pool = pool_config();

    let handle = registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register mysql");
    assert_eq!(handle.db_type(), DatabaseType::Mysql);

    let tables = handle
        .adapter()
        .list_tables(Some("test"))
        .await
        .expect("list tables");
    assert!(
        tables.iter().any(|t| t.name == "seeded"),
        "seeded table missing"
    );

    let report = registry.health_check("mysql").await.expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
}

/// B1 (`docs/interfaces.md` §8.3 #5) against a real PostgreSQL: the allow-list
/// filters discovery and rejects out-of-scope `schema` arguments.
///
/// Reverse case: the second registration has an **empty** allow-list and does
/// see `secret` — remove the filter and the first half of this test goes red.
#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn postgres_schema_allow_list_filters_discovery() {
    let container =
        with_optional_port(Postgres::default(), 5432, "PLATFORM_TESTCONTAINERS_PG_PORT")
            .start()
            .await
            .expect("start postgres");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("postgres port");

    let admin_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    for stmt in [
        "CREATE SCHEMA secret",
        "CREATE TABLE seeded (id INT PRIMARY KEY)",
        "CREATE TABLE secret.hidden (id INT PRIMARY KEY)",
    ] {
        sqlx::query(stmt).execute(&pool).await.expect("seed schema");
    }

    std::env::set_var("DS_TEST_PG_PW", "postgres");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "pg-b1",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Env {
            var: "DS_TEST_PG_PW".into(),
        },
    );
    spec.host = Some(host);
    spec.port = Some(port);
    spec.database = Some("postgres".into());
    spec.username = Some("postgres".into());
    spec.pool = pool_config();
    spec.allowed_schemas = vec!["public".into()];

    let handle = registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register postgres");
    let adapter = handle.adapter();

    let schemas = adapter.list_schemas().await.expect("list schemas");
    assert!(schemas.iter().any(|s| s == "public"), "{schemas:?}");
    assert!(
        !schemas.iter().any(|s| s == "secret"),
        "`secret` leaked into list_schemas: {schemas:?}"
    );
    assert!(
        adapter
            .search_schema("hidden")
            .await
            .expect("search")
            .is_empty(),
        "`secret.hidden` leaked into search_schema"
    );
    assert!(matches!(
        adapter.list_tables(Some("secret")).await,
        Err(PlatformError::Forbidden)
    ));

    // Control: with no allow-list the same server does expose `secret`.
    spec.id = "pg-b1-open".into();
    spec.allowed_schemas = Vec::new();
    let open = registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register open postgres");
    let schemas = open.adapter().list_schemas().await.expect("list schemas");
    assert!(schemas.iter().any(|s| s == "secret"), "{schemas:?}");
    assert!(!open
        .adapter()
        .search_schema("hidden")
        .await
        .expect("search")
        .is_empty());
}
