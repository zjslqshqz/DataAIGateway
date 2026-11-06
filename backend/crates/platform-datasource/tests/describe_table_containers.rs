//! C2 — `describe_table` introspection against real PostgreSQL and MySQL.
//!
//! `docs/progress.md` §7.10 recorded that the v2 §15.2 introspection additions
//! (`comment` / `foreign_keys` / `estimated_rows`) had SQLite unit coverage
//! only, with PostgreSQL verified by hand and MySQL never run — and that neither
//! dialect had a container regression. These tests close that gap.
//!
//! Docker is required, so they are `#[ignore]`d by default. Run them with:
//! `cargo test -p platform-datasource --test describe_table_containers -- --ignored`.
//! The container is reached through the resolved [`host_of`], so the suite works
//! with a local, remote (DinD) or `tcp://` Docker daemon alike.

mod support;

use platform_core::PlatformError;

use support::{host_of, with_optional_port};
use testcontainers_modules::mysql::Mysql;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

const SEEDED_ROWS: i32 = 500;

/// Build a `PgAdapter`-backed registry entry over the started container.
async fn pg_adapter(host: &str, port: u16) -> platform_datasource::DataSourceHandle {
    use platform_core::DatabaseType;
    use platform_datasource::{
        CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig,
    };

    std::env::set_var("DS_C2_PG_PW", "postgres");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "pg",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Env {
            var: "DS_C2_PG_PW".into(),
        },
    );
    spec.host = Some(host.to_string());
    spec.port = Some(port);
    spec.database = Some("postgres".into());
    spec.username = Some("postgres".into());
    spec.pool = PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    };
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register postgres")
}

async fn mysql_adapter(host: &str, port: u16) -> platform_datasource::DataSourceHandle {
    use platform_core::DatabaseType;
    use platform_datasource::{
        CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig,
    };

    std::env::set_var("DS_C2_MYSQL_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_C2_MYSQL_PW".into(),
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
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register mysql")
}

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn postgres_describes_comments_foreign_keys_and_estimated_rows() {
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

    // A parent with a commented column, and a child with a named FK to it.
    sqlx::query("CREATE TABLE parent (id INT PRIMARY KEY, name TEXT, note TEXT)")
        .execute(&pool)
        .await
        .expect("create parent");
    sqlx::query("COMMENT ON COLUMN parent.name IS 'display name'")
        .execute(&pool)
        .await
        .expect("comment column");
    sqlx::query(
        "CREATE TABLE child (id INT PRIMARY KEY, parent_id INT, \
         CONSTRAINT child_parent_fk FOREIGN KEY (parent_id) REFERENCES parent(id))",
    )
    .execute(&pool)
    .await
    .expect("create child");
    // Enough rows that `reltuples` is a meaningful, non-`-1` estimate.
    sqlx::query(
        "INSERT INTO parent (id, name) SELECT g, 'name-' || g FROM generate_series(1, $1) g",
    )
    .bind(SEEDED_ROWS)
    .execute(&pool)
    .await
    .expect("seed parent");
    sqlx::query("ANALYZE parent")
        .execute(&pool)
        .await
        .expect("analyze parent");

    let handle = pg_adapter(&host, port).await;
    let adapter = handle.adapter();

    // Foreign keys come from pg_constraint, keyed by the real constraint name.
    let child = adapter
        .describe_table(Some("public"), "child")
        .await
        .expect("describe child");
    assert_eq!(child.foreign_keys.len(), 1, "one FK expected: {child:?}");
    let fk = &child.foreign_keys[0];
    assert_eq!(fk.name.as_deref(), Some("child_parent_fk"));
    assert_eq!(fk.columns, vec!["parent_id".to_string()]);
    assert_eq!(fk.referenced_table, "parent");
    assert_eq!(fk.referenced_columns, vec!["id".to_string()]);

    // Comments come from pg_description; an uncommented column stays `None`.
    let parent = adapter
        .describe_table(Some("public"), "parent")
        .await
        .expect("describe parent");
    let name = parent
        .columns
        .iter()
        .find(|c| c.name == "name")
        .expect("column `name`");
    assert_eq!(name.comment.as_deref(), Some("display name"));
    let note = parent
        .columns
        .iter()
        .find(|c| c.name == "note")
        .expect("column `note`");
    assert_eq!(note.comment, None, "an uncommented column has no comment");

    // reltuples is an estimate but must be present (not the `-1` sentinel) once
    // the table has been analysed.
    let estimated = parent
        .estimated_rows
        .expect("analysed table should carry an estimate");
    assert!(
        estimated >= i64::from(SEEDED_ROWS) / 2,
        "estimate {estimated} is far below the {SEEDED_ROWS} seeded rows"
    );

    // §8.3 #8 v2 / F-01: an explicit missing schema must be reported on all
    // three entry points, not silently turned into an empty result.
    for err in [
        adapter.list_tables(Some("nope")).await.unwrap_err(),
        adapter
            .describe_table(Some("nope"), "parent")
            .await
            .unwrap_err(),
        adapter
            .sample_data(Some("nope"), "parent", 1)
            .await
            .unwrap_err(),
    ] {
        assert!(matches!(err, PlatformError::BadRequest(_)), "{err}");
        assert!(err.to_string().contains("missing_schema"), "{err}");
    }
}

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn mysql_describes_comments_foreign_keys_and_estimated_rows() {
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

    let admin_url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to seed");

    // MySQL comments are inline; the FK needs an InnoDB table.
    sqlx::query(
        "CREATE TABLE parent (id INT PRIMARY KEY, \
         name VARCHAR(64) COMMENT 'display name', note VARCHAR(64))",
    )
    .execute(&pool)
    .await
    .expect("create parent");
    sqlx::query(
        "CREATE TABLE child (id INT PRIMARY KEY, parent_id INT, \
         CONSTRAINT child_parent_fk FOREIGN KEY (parent_id) REFERENCES parent(id))",
    )
    .execute(&pool)
    .await
    .expect("create child");
    for id in 1..=SEEDED_ROWS {
        sqlx::query("INSERT INTO parent (id, name) VALUES (?, ?)")
            .bind(id)
            .bind(format!("name-{id}"))
            .execute(&pool)
            .await
            .expect("seed parent");
    }
    // Force statistics collection so `information_schema.tables.table_rows` is
    // populated rather than NULL.
    sqlx::query("ANALYZE TABLE parent")
        .execute(&pool)
        .await
        .expect("analyze parent");

    let handle = mysql_adapter(&host, port).await;
    let adapter = handle.adapter();

    let child = adapter
        .describe_table(Some("test"), "child")
        .await
        .expect("describe child");
    assert_eq!(child.foreign_keys.len(), 1, "one FK expected: {child:?}");
    let fk = &child.foreign_keys[0];
    assert_eq!(fk.name.as_deref(), Some("child_parent_fk"));
    assert_eq!(fk.columns, vec!["parent_id".to_string()]);
    assert_eq!(fk.referenced_table, "parent");
    assert_eq!(fk.referenced_columns, vec!["id".to_string()]);

    let parent = adapter
        .describe_table(Some("test"), "parent")
        .await
        .expect("describe parent");
    let name = parent
        .columns
        .iter()
        .find(|c| c.name == "name")
        .expect("column `name`");
    assert_eq!(name.comment.as_deref(), Some("display name"));
    // MySQL reports '' for an uncommented column; the adapter normalises it away.
    let note = parent
        .columns
        .iter()
        .find(|c| c.name == "note")
        .expect("column `note`");
    assert_eq!(note.comment, None, "empty comment should normalise to None");

    // TABLE_ROWS is an estimate; after ANALYZE TABLE it must be present.
    assert!(
        parent.estimated_rows.is_some(),
        "analysed InnoDB table should carry a row estimate: {parent:?}"
    );

    // §8.3 #8 v2 / F-01: an explicit missing schema must be reported on all
    // three entry points, not silently turned into an empty result.
    for err in [
        adapter.list_tables(Some("nope")).await.unwrap_err(),
        adapter
            .describe_table(Some("nope"), "parent")
            .await
            .unwrap_err(),
        adapter
            .sample_data(Some("nope"), "parent", 1)
            .await
            .unwrap_err(),
    ] {
        assert!(matches!(err, PlatformError::BadRequest(_)), "{err}");
        assert!(err.to_string().contains("missing_schema"), "{err}");
    }
}
