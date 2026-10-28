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
    CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig, QueryLimits,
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
    for stmt in [
        "CREATE TABLE seeded (id INT PRIMARY KEY, name TEXT)",
        "CREATE SCHEMA secret",
        "CREATE TABLE secret.hidden (id INT PRIMARY KEY)",
    ] {
        sqlx::query(stmt).execute(&pool).await.expect("seed schema");
    }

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

    // B1 (`docs/interfaces.md` §8.3 #5): the registration above has an empty
    // allow-list and therefore still sees `secret` — that is the control half,
    // so the filtered assertions below cannot pass vacuously.
    let open_schemas = handle.adapter().list_schemas().await.expect("list schemas");
    assert!(
        open_schemas.iter().any(|s| s == "secret"),
        "{open_schemas:?}"
    );
    assert!(!handle
        .adapter()
        .search_schema("hidden")
        .await
        .expect("search")
        .is_empty());

    let mut restricted_spec = spec.clone();
    restricted_spec.id = "pg-restricted".into();
    restricted_spec.allowed_schemas = vec!["public".into()];
    let restricted = registry
        .register_from_spec(&restricted_spec, &EnvResolver)
        .await
        .expect("register restricted postgres");

    let schemas = restricted
        .adapter()
        .list_schemas()
        .await
        .expect("list schemas");
    assert!(schemas.iter().any(|s| s == "public"), "{schemas:?}");
    assert!(
        !schemas.iter().any(|s| s == "secret"),
        "`secret` leaked into list_schemas: {schemas:?}"
    );
    assert!(
        restricted
            .adapter()
            .search_schema("hidden")
            .await
            .expect("search")
            .is_empty(),
        "`secret.hidden` leaked into search_schema"
    );
    assert!(matches!(
        restricted.adapter().list_tables(Some("secret")).await,
        Err(PlatformError::Forbidden)
    ));

    // B2 (`docs/interfaces.md` §19.1): a capped read stops at the cap and
    // says so, while an exact fit is reported as complete — the control half
    // keeps `truncated` from being vacuously true.
    let capped = handle
        .adapter()
        .execute_readonly(
            "SELECT g FROM generate_series(1, 1000) AS g",
            QueryLimits {
                max_rows: 5,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("capped read");
    assert_eq!(capped.row_count, 5);
    assert!(capped.truncated, "capped read was not flagged");

    let exact = handle
        .adapter()
        .execute_readonly(
            "SELECT g FROM generate_series(1, 5) AS g",
            QueryLimits {
                max_rows: 5,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("exact read");
    assert_eq!(exact.row_count, 5);
    assert!(!exact.truncated, "exact fit was flagged as truncated");

    let byte_capped = handle
        .adapter()
        .execute_readonly(
            "SELECT repeat('x', 100) FROM generate_series(1, 50)",
            QueryLimits {
                max_rows: 1000,
                max_bytes: 300,
            },
        )
        .await
        .expect("byte-capped read");
    assert!(byte_capped.truncated, "byte cap was not flagged");
    let serialized = serde_json::to_string(&byte_capped.rows)
        .expect("serialize rows")
        .len();
    assert!(serialized <= 300, "{serialized} > 300");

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
    for id in 0..100 {
        sqlx::query("INSERT INTO seeded (id, name) VALUES (?, ?)")
            .bind(id)
            .bind(format!("row-{id}"))
            .execute(&pool)
            .await
            .expect("seed rows");
    }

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

    // B2 (§19.1): the derived-table wrapper still streams and stops at the cap.
    let capped = handle
        .adapter()
        .execute_readonly(
            "SELECT id FROM seeded ORDER BY id",
            QueryLimits {
                max_rows: 3,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("capped read");
    assert_eq!(capped.row_count, 3);
    assert!(capped.truncated, "capped read was not flagged");

    let report = registry.health_check("mysql").await.expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
}
