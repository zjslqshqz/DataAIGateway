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
use support::{host_of, with_optional_port, with_optional_port_request};
use testcontainers_modules::mysql::Mysql;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{GenericImage, ImageExt};

fn pool_config() -> PoolConfig {
    PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    }
}

/// The bundled `Mysql` module waits for 8.x-only log lines (X Plugin), so pin
/// 5.5 through a `GenericImage` and wait for the final listening server.
async fn start_mysql55() -> (
    testcontainers_modules::testcontainers::ContainerAsync<GenericImage>,
    String,
    u16,
) {
    let container = with_optional_port_request(
        GenericImage::new("mysql", "5.5")
            .with_exposed_port(3306.tcp())
            .with_wait_for(WaitFor::message_on_either_std("port: 3306"))
            .with_env_var("MYSQL_ALLOW_EMPTY_PASSWORD", "yes")
            .with_env_var("MYSQL_DATABASE", "test"),
        3306,
        "PLATFORM_TESTCONTAINERS_MYSQL55_PORT",
    )
    .start()
    .await
    .expect("start mysql 5.5");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(3306)
        .await
        .expect("mysql port");
    (container, host, port)
}

#[tokio::test]
#[ignore = "requires Docker (testcontainers)"]
async fn postgres_builds_pool_and_lists_tables() {
    // Pinned to 16: §20.9 asks for a *real PG16* reverse case, and the module
    // default is still postgres:11-alpine.
    let container = with_optional_port_request(
        Postgres::default().with_tag("16-alpine"),
        5432,
        "PLATFORM_TESTCONTAINERS_PG_PORT",
    )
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
    // §20.9 says *real PG16*: assert it instead of trusting the image tag.
    let version: String = sqlx::query_scalar("SHOW server_version")
        .fetch_one(&pool)
        .await
        .expect("server version");
    assert!(
        version.starts_with("16."),
        "expected PostgreSQL 16, got {version}"
    );
    for stmt in [
        "CREATE TABLE seeded (id INT PRIMARY KEY, name TEXT)",
        "CREATE SCHEMA secret",
        "CREATE TABLE secret.hidden (id INT PRIMARY KEY)",
        "CREATE SCHEMA aaa_hidden",
        "CREATE TABLE public.needle_target (id INT)",
        "CREATE TABLE seeded_child (id INT PRIMARY KEY, seeded_id INT REFERENCES seeded(id), note TEXT)",
        "CREATE INDEX seeded_name_idx ON seeded(name)",
        "COMMENT ON COLUMN seeded.name IS 'display name'",
        // §47.1: legal PG names that need quoting.
        "CREATE TABLE public.\"images-keyword\" (id INT PRIMARY KEY, \"odd name\" TEXT)",
        "INSERT INTO public.\"images-keyword\" (id, \"odd name\") VALUES (1, 'x')",
        "CREATE TABLE public.\"函数说明\" (id INT)",
        "CREATE TABLE public.\"a\"\"b\" (id INT)",
        "INSERT INTO public.\"a\"\"b\" (id) VALUES (1)",
        // §19.1.2: exact decimals (scale must survive, no float rounding).
        "CREATE TABLE public.numeric_probe (id INT PRIMARY KEY, amount NUMERIC(12,2), ratio NUMERIC)",
        "INSERT INTO public.numeric_probe (id, amount, ratio) VALUES (1, 399.50, 0.1000)",
    ] {
        sqlx::query(stmt).execute(&pool).await.expect("seed schema");
    }
    // More than the old 1001-row cap, in a schema that sorts before `public`:
    // this is the regression fixture for §8.3 #10 / §8.4 (filter before page).
    let wide_columns = (1..=1100)
        .map(|i| format!("needle_probe_col_{i:04} INT"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE aaa_hidden.wide_hidden ({wide_columns})"
    )))
    .execute(&pool)
    .await
    .expect("seed wide hidden table");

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

    // §47.1: names with `-`, spaces / CJK, and embedded quotes work through the
    // metadata path instead of being rejected as "invalid identifier".
    let weird = handle
        .adapter()
        .describe_table(Some("public"), "images-keyword")
        .await
        .expect("describe quoted name");
    assert!(weird.columns.iter().any(|c| c.name == "odd name"));
    let sampled = handle
        .adapter()
        .sample_data(Some("public"), "images-keyword", 5)
        .await
        .expect("sample quoted name");
    assert_eq!(sampled.row_count, 1);
    let quoted_stats = handle
        .adapter()
        .table_stats(Some("public"), "images-keyword", false)
        .await
        .expect("stats quoted name");
    assert_eq!(quoted_stats.table, "images-keyword");
    assert!(handle
        .adapter()
        .describe_table(Some("public"), "函数说明")
        .await
        .is_ok());
    assert!(handle
        .adapter()
        .describe_table(Some("public"), "a\"b")
        .await
        .is_ok());
    let quoted_sample = handle
        .adapter()
        .sample_data(Some("public"), "a\"b", 5)
        .await
        .expect("sample quote-shaped name");
    assert_eq!(quoted_sample.row_count, 1);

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
    assert!(matches!(
        restricted
            .adapter()
            .inspect_metadata(Some("secret"), &[], None, 10)
            .await,
        Err(PlatformError::Forbidden)
    ));
    assert!(matches!(
        restricted
            .adapter()
            .table_stats(Some("secret"), "hidden", false)
            .await,
        Err(PlatformError::Forbidden)
    ));

    // §8.3 #10: aaa_hidden has 1100 matching columns and sorts before public.
    // The old LIMIT 1001 fetched only those and silently dropped needle_target.
    assert!(
        restricted
            .adapter()
            .search_schema("needle")
            .await
            .expect("search visible target")
            .iter()
            .any(|r| r.table == "needle_target"),
        "visible match starved by hidden schema rows"
    );

    // §8.4: paging past row 1000 must still return rows, and `truncated` must
    // reflect whether anything follows this page.
    let mut hidden_spec = spec.clone();
    hidden_spec.id = "pg-hidden-only".into();
    hidden_spec.allowed_schemas = vec!["aaa_hidden".into()];
    let hidden = registry
        .register_from_spec(&hidden_spec, &EnvResolver)
        .await
        .expect("register hidden-only postgres");
    let (first, more) = hidden
        .adapter()
        .search_schema_page("probe_col", 200, 0)
        .await
        .expect("first page");
    assert_eq!(first.len(), 200);
    assert!(more, "first page must report more");
    let (tail, more) = hidden
        .adapter()
        .search_schema_page("probe_col", 200, 1000)
        .await
        .expect("page past the old cap");
    assert_eq!(tail.len(), 100, "rows past 1000 must be reachable");
    assert!(!more, "the last page must not report more");

    // §41: metadata is aggregated per table, with columns / primary key /
    // indexes / foreign keys and column comments.
    let metadata = handle
        .adapter()
        .inspect_metadata(
            Some("public"),
            &["seeded".into(), "seeded_child".into()],
            None,
            10,
        )
        .await
        .expect("inspect metadata");
    assert_eq!(metadata.schema, "public");
    assert_eq!(metadata.tables.len(), 2);
    let seeded = metadata
        .tables
        .iter()
        .find(|table| table.table == "seeded")
        .expect("seeded metadata");
    assert_eq!(seeded.primary_key, vec!["id"]);
    assert!(seeded
        .columns
        .iter()
        .any(|column| column.name == "name" && column.comment.as_deref() == Some("display name")));
    assert!(seeded
        .indexes
        .iter()
        .any(|index| index.name == "seeded_name_idx" && !index.unique));
    let child = metadata
        .tables
        .iter()
        .find(|table| table.table == "seeded_child")
        .expect("child metadata");
    assert_eq!(child.foreign_keys[0].referenced_table, "seeded");
    assert_eq!(child.primary_key, vec!["id"]);

    // §43: PG size/estimate stats; engine / auto_increment / checksum are null.
    let stats = handle
        .adapter()
        .table_stats(Some("public"), "seeded", false)
        .await
        .expect("table stats");
    assert_eq!(stats.schema, "public");
    assert_eq!(stats.table, "seeded");
    assert!(stats.data_length.is_some());
    assert!(stats.engine.is_none());
    assert!(stats.auto_increment.is_none());
    assert!(stats.checksum.is_none());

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

    // §19.1.2: `numeric` must decode to the exact decimal string, not null.
    let decimals = handle
        .adapter()
        .execute_readonly(
            "SELECT amount, ratio FROM numeric_probe WHERE id = 1",
            QueryLimits {
                max_rows: 10,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("numeric read");
    assert_eq!(decimals.row_count, 1);
    assert_eq!(decimals.rows[0][0], serde_json::json!("399.5"));
    assert_eq!(decimals.rows[0][1], serde_json::json!("0.1"));

    // M12 P1 (`docs/interfaces.md` §20.2 #3 / §20.9): a write-enabled data
    // source gets its **own** non-read-only pool, while the read-only pool
    // keeps refusing writes at the database level.
    let mut writer_spec = spec.clone();
    writer_spec.id = "pg-write".into();
    writer_spec.readonly = false;
    writer_spec.write_enabled = true;
    let writer = registry
        .register_from_spec(&writer_spec, &EnvResolver)
        .await
        .expect("register writable postgres");
    assert!(
        writer.write_adapter().is_some(),
        "write_enabled data source got no write pool"
    );
    // Control half: without the opt-in there is no write pool at all.
    assert!(
        handle.write_adapter().is_none(),
        "read-only data source must not get a write pool"
    );

    let write = writer.write_adapter().expect("write pool");
    let inserted = write
        .execute_statement(
            "INSERT INTO seeded (id, name) VALUES (1000, 'from-write-pool')",
            false,
            5 * 1024 * 1024,
        )
        .await
        .expect("insert through write pool");
    assert_eq!(inserted.rows_affected, 1);
    assert_eq!(inserted.additional_result_sets, 0);
    assert!(inserted.columns.is_empty() && inserted.rows.is_empty());

    // §20.9 wants both halves on the **same** data source: the row lands via
    // the write pool and is visible to the read pool …
    let read_back = writer
        .adapter()
        .execute_readonly(
            "SELECT name FROM seeded WHERE id = 1000",
            QueryLimits::default(),
        )
        .await
        .expect("read back through read pool");
    assert_eq!(read_back.row_count, 1, "{:?}", read_back.rows);

    // `expect_rows` path: `DML ... RETURNING` streams a result set.
    let returning = write
        .execute_statement(
            "INSERT INTO seeded (id, name) VALUES (1001, 'returned') RETURNING id, name",
            true,
            5 * 1024 * 1024,
        )
        .await
        .expect("insert returning");
    assert_eq!(
        returning.columns,
        vec!["id".to_string(), "name".to_string()]
    );
    assert_eq!(returning.rows.len(), 1);
    // PG's `CALL` cannot produce result sets; a single set stays single.
    assert_eq!(returning.additional_result_sets, 0);

    // … while the same INSERT is refused by that source's read-only pool, so
    // the assertions above cannot pass on a single shared pool (§20.9).
    let denied = writer
        .adapter()
        .execute_readonly(
            "INSERT INTO seeded (id, name) VALUES (1002, 'via-read-pool')",
            QueryLimits::default(),
        )
        .await;
    let err = denied.expect_err("read-only pool accepted a write");
    match &err {
        PlatformError::DatabaseError(sqlx::Error::Database(e)) => {
            assert_eq!(e.code().as_deref(), Some("25006"), "unexpected: {err}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let after_denial = writer
        .adapter()
        .execute_readonly(
            "SELECT count(*) AS n FROM seeded WHERE id = 1002",
            QueryLimits::default(),
        )
        .await
        .expect("count after denied write");
    assert_eq!(
        after_denial.rows[0][0].as_i64(),
        Some(0),
        "{:?}",
        after_denial.rows
    );

    // §20.5: PG session transactions + savepoints run through the write pool.
    let mut writer_spec = spec.clone();
    writer_spec.id = "pg-write".into();
    writer_spec.readonly = false;
    writer_spec.write_enabled = true;
    let writer = registry
        .register_from_spec(&writer_spec, &EnvResolver)
        .await
        .expect("register writable postgres");
    let write = writer.write_adapter().expect("pg write pool");
    write
        .execute_statement("CREATE TABLE tx_probe (id INT PRIMARY KEY)", false, 4096)
        .await
        .expect("DDL through the PG write path");
    let mut session = write.begin_session().await.expect("open PG session");
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN on PG");
    for id in [1, 2, 3] {
        session
            .execute(
                &format!("INSERT INTO tx_probe (id) VALUES ({id})"),
                false,
                4096,
            )
            .await
            .expect("insert inside PG session");
        if id == 1 {
            session
                .execute("SAVEPOINT sp1", false, 4096)
                .await
                .expect("SAVEPOINT on PG");
        } else if id == 2 {
            session
                .execute("ROLLBACK TO SAVEPOINT sp1", false, 4096)
                .await
                .expect("ROLLBACK TO SAVEPOINT on PG");
        }
    }
    session
        .execute("RELEASE SAVEPOINT sp1", false, 4096)
        .await
        .expect("RELEASE SAVEPOINT on PG");
    session
        .execute("COMMIT", false, 4096)
        .await
        .expect("COMMIT on PG");
    let ids: Vec<i64> = handle
        .adapter()
        .execute_readonly(
            "SELECT id FROM tx_probe ORDER BY id",
            QueryLimits::default(),
        )
        .await
        .expect("read PG session rows")
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(serde_json::Value::as_i64))
        .collect();
    assert_eq!(
        ids,
        vec![1, 3],
        "PG savepoint rollback must discard only row 2"
    );

    let report = registry.health_check("pg").await.expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
    assert!(report.latency_ms.is_some());
    let version = report.server_version.expect("pg server version");
    assert!(
        version.starts_with("16."),
        "unexpected PG version {version}"
    );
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
    for stmt in [
        "CREATE TABLE stats_auto (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(64))",
        "INSERT INTO stats_auto (name) VALUES ('one')",
        // §47.1: legal MySQL names that need backtick quoting.
        "CREATE TABLE `images-keyword` (id INT PRIMARY KEY, `odd name` VARCHAR(16))",
        "INSERT INTO `images-keyword` (id, `odd name`) VALUES (1, 'x')",
        "CREATE TABLE `函数说明` (id INT)",
        "CREATE TABLE `a``b` (id INT)",
        "INSERT INTO `a``b` (id) VALUES (1)",
        // §19.1.2: exact decimals (scale must survive, no float rounding).
        "CREATE TABLE numeric_probe (id INT PRIMARY KEY, amount DECIMAL(12,2), ratio DECIMAL(20,4))",
        "INSERT INTO numeric_probe (id, amount, ratio) VALUES (1, 399.50, 0.1000)",
    ] {
        sqlx::query(stmt)
            .execute(&pool)
            .await
            .expect("seed stats table");
    }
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

    // §47.1: the live report's `bgmw1.0` tables (`images-keyword`, CJK names)
    // must work end to end; embedded backticks are doubled, never executed.
    let weird = handle
        .adapter()
        .describe_table(Some("test"), "images-keyword")
        .await
        .expect("describe quoted name");
    assert!(weird.columns.iter().any(|c| c.name == "odd name"));
    let sampled = handle
        .adapter()
        .sample_data(Some("test"), "images-keyword", 5)
        .await
        .expect("sample quoted name");
    assert_eq!(sampled.row_count, 1);
    let quoted_stats = handle
        .adapter()
        .table_stats(Some("test"), "images-keyword", false)
        .await
        .expect("stats quoted name");
    assert_eq!(quoted_stats.table, "images-keyword");
    assert!(handle
        .adapter()
        .describe_table(Some("test"), "函数说明")
        .await
        .is_ok());
    assert!(handle
        .adapter()
        .describe_table(Some("test"), "a`b")
        .await
        .is_ok());
    let quoted_sample = handle
        .adapter()
        .sample_data(Some("test"), "a`b", 5)
        .await
        .expect("sample backtick-shaped name");
    assert_eq!(quoted_sample.row_count, 1);

    // §41: MySQL metadata uses the same aggregation path.
    let metadata = handle
        .adapter()
        .inspect_metadata(Some("test"), &["seeded".into()], None, 10)
        .await
        .expect("inspect metadata");
    assert_eq!(metadata.tables.len(), 1);
    assert_eq!(metadata.tables[0].primary_key, vec!["id"]);
    assert!(metadata.tables[0]
        .columns
        .iter()
        .any(|column| column.name == "name"));

    // §43: MySQL reports engine / size / auto_increment, and CHECKSUM on demand.
    let stats = handle
        .adapter()
        .table_stats(Some("test"), "seeded", false)
        .await
        .expect("table stats");
    assert_eq!(stats.table, "seeded");
    assert!(stats.engine.is_some());
    assert!(stats.estimated_rows.is_some());
    assert!(stats.data_length.is_some());
    assert!(stats.auto_increment.is_none());
    assert!(stats.checksum.is_none());
    let stats = handle
        .adapter()
        .table_stats(Some("test"), "stats_auto", true)
        .await
        .expect("table stats with checksum");
    assert!(stats.auto_increment.is_some());
    assert!(stats.checksum.is_some(), "{stats:?}");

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

    // §19.1.2: `DECIMAL` must decode to the exact decimal string, not null.
    let decimals = handle
        .adapter()
        .execute_readonly(
            "SELECT amount, ratio FROM numeric_probe WHERE id = 1",
            QueryLimits {
                max_rows: 10,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("decimal read");
    assert_eq!(decimals.row_count, 1);
    assert_eq!(decimals.rows[0][0], serde_json::json!("399.5"));
    assert_eq!(decimals.rows[0][1], serde_json::json!("0.1"));

    // M12 P1 (`docs/interfaces.md` §20.2 #3 / §20.9): same shape on MySQL — a
    // write-enabled source gets a writable pool, the read-only pool still
    // refuses writes.
    let mut writer_spec = spec.clone();
    writer_spec.id = "mysql-write".into();
    writer_spec.readonly = false;
    writer_spec.write_enabled = true;
    let writer = registry
        .register_from_spec(&writer_spec, &EnvResolver)
        .await
        .expect("register writable mysql");
    assert!(
        writer.write_adapter().is_some(),
        "write_enabled data source got no write pool"
    );
    assert!(
        handle.write_adapter().is_none(),
        "read-only data source must not get a write pool"
    );

    let write = writer.write_adapter().expect("write pool");
    let inserted = write
        .execute_statement(
            "INSERT INTO seeded (id, name) VALUES (1000, 'from-write-pool')",
            false,
            5 * 1024 * 1024,
        )
        .await
        .expect("insert through write pool");
    assert_eq!(inserted.rows_affected, 1);
    assert_eq!(inserted.additional_result_sets, 0);

    // §20.5 / §47.4: session transactions send BEGIN / ROLLBACK as ordinary
    // statements. MySQL rejects TCL on the prepared-statement protocol (1295),
    // so these must go over the simple protocol — on 8.x as well as 5.5.
    let mut session = write.begin_session().await.expect("open MySQL session");
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN on MySQL");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1001, 'tx-row')",
            false,
            4096,
        )
        .await
        .expect("write inside MySQL session");
    session
        .execute("ROLLBACK", false, 4096)
        .await
        .expect("ROLLBACK on MySQL");
    let leaked: i64 = handle
        .adapter()
        .execute_readonly(
            "SELECT COUNT(*) AS n FROM seeded WHERE id = 1001",
            QueryLimits::default(),
        )
        .await
        .expect("count rolled-back row")
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(-1);
    assert_eq!(leaked, 0, "ROLLBACK must discard the session write");

    // SAVEPOINT / ROLLBACK TO SAVEPOINT stay inside the transaction (§20.5.4 #4)
    // and must also use the simple protocol on MySQL.
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN before SAVEPOINT");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1002, 'keep-1')",
            false,
            4096,
        )
        .await
        .expect("write before SAVEPOINT");
    session
        .execute("SAVEPOINT sp1", false, 4096)
        .await
        .expect("SAVEPOINT on MySQL");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1003, 'drop-me')",
            false,
            4096,
        )
        .await
        .expect("write after SAVEPOINT");
    session
        .execute("ROLLBACK TO SAVEPOINT sp1", false, 4096)
        .await
        .expect("ROLLBACK TO SAVEPOINT on MySQL");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1004, 'keep-2')",
            false,
            4096,
        )
        .await
        .expect("write after partial rollback");
    session
        .execute("COMMIT", false, 4096)
        .await
        .expect("COMMIT after savepoint rollback");

    let kept: Vec<i64> = handle
        .adapter()
        .execute_readonly(
            "SELECT id FROM seeded WHERE id IN (1002, 1003, 1004) ORDER BY id",
            QueryLimits::default(),
        )
        .await
        .expect("read savepoint rows")
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(serde_json::Value::as_i64))
        .collect();
    assert_eq!(
        kept,
        vec![1002, 1004],
        "ROLLBACK TO SAVEPOINT must discard only the row after the savepoint"
    );

    // RELEASE SAVEPOINT is also TCL: it must run over the simple protocol and
    // not disturb the surrounding transaction.
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN before RELEASE SAVEPOINT");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1005, 'keep-3')",
            false,
            4096,
        )
        .await
        .expect("write before RELEASE SAVEPOINT");
    session
        .execute("SAVEPOINT sp2", false, 4096)
        .await
        .expect("SAVEPOINT sp2");
    session
        .execute("RELEASE SAVEPOINT sp2", false, 4096)
        .await
        .expect("RELEASE SAVEPOINT on MySQL");
    session
        .execute(
            "INSERT INTO seeded (id, name) VALUES (1006, 'keep-4')",
            false,
            4096,
        )
        .await
        .expect("write after RELEASE SAVEPOINT");
    session
        .execute("COMMIT", false, 4096)
        .await
        .expect("COMMIT after RELEASE SAVEPOINT");
    let released: Vec<i64> = handle
        .adapter()
        .execute_readonly(
            "SELECT id FROM seeded WHERE id IN (1005, 1006) ORDER BY id",
            QueryLimits::default(),
        )
        .await
        .expect("read released-savepoint rows")
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(serde_json::Value::as_i64))
        .collect();
    assert_eq!(released, vec![1005, 1006]);

    // Both halves on the same source (§20.9): the row written through the write
    // pool is visible to the read pool, which still refuses to write.
    let read_back = writer
        .adapter()
        .execute_readonly(
            "SELECT name FROM seeded WHERE id = 1000",
            QueryLimits::default(),
        )
        .await
        .expect("read back through read pool");
    assert_eq!(read_back.row_count, 1, "{:?}", read_back.rows);

    let denied = writer
        .adapter()
        .execute_readonly(
            "INSERT INTO seeded (id, name) VALUES (1001, 'via-read-pool')",
            QueryLimits::default(),
        )
        .await;
    let err = denied.expect_err("read-only pool accepted a write");
    match &err {
        PlatformError::DatabaseError(sqlx::Error::Database(e)) => {
            // MySQL reports 1792 with SQLSTATE 25006; `code()` is the SQLSTATE.
            assert_eq!(e.code().as_deref(), Some("25006"), "unexpected: {err}");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // §20.4 #8 / §20.10 P2a: `CALL` yields one result set per `SELECT`; only
    // the first is returned, the rest are counted (and must still be drained).
    // Creating the routine through the *write path* also covers DDL on the
    // simple protocol (prepared statements reject it with 1295).
    write
        .execute_statement(
            "CREATE PROCEDURE two_sets() BEGIN SELECT 41 AS first_set; SELECT 42 AS second_set; END",
            false,
            5 * 1024 * 1024,
        )
        .await
        .expect("create procedure through the write path");
    let called = write
        .execute_statement("CALL two_sets()", true, 5 * 1024 * 1024)
        .await
        .expect("call procedure");
    assert_eq!(called.columns, vec!["first_set".to_string()]);
    assert_eq!(called.rows.len(), 1);
    assert_eq!(called.rows[0][0].as_i64(), Some(41));
    assert_eq!(
        called.additional_result_sets, 1,
        "second result set was not counted"
    );

    // A DSN without a database must fail with an actionable error on 8.x too.
    let mut no_db = spec.clone();
    no_db.id = "mysql-nodb".into();
    no_db.database = None;
    let nodb = registry
        .register_from_spec(&no_db, &EnvResolver)
        .await
        .expect("register db-less mysql");
    let err = nodb
        .adapter()
        .list_tables(None)
        .await
        .expect_err("schema-less call without a default database must fail");
    assert!(
        matches!(&err, PlatformError::BadRequest(msg) if msg.starts_with("missing_default_schema")),
        "{err}"
    );

    let report = registry.health_check("mysql").await.expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
    let version = report.server_version.expect("mysql server version");
    assert!(!version.is_empty(), "empty MySQL version");
}

/// §47.4: MySQL 5.5 rejects `START TRANSACTION READ ONLY` (1064), which used to
/// make *every* read fail. The adapter must detect the version and skip the
/// transaction; the read-only statement guard still applies.
#[tokio::test]
#[ignore = "requires Docker (testcontainers) and the mysql:5.5 image"]
async fn mysql55_reads_without_read_only_transaction() {
    let (_container, host, port) = start_mysql55().await;

    let admin_url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    let version: String = sqlx::query_scalar("SELECT VERSION()")
        .fetch_one(&pool)
        .await
        .expect("server version");
    assert!(
        version.starts_with("5.5."),
        "expected MySQL 5.5, got {version}"
    );
    sqlx::query("CREATE TABLE legacy_read (id INT PRIMARY KEY, name VARCHAR(16))")
        .execute(&pool)
        .await
        .expect("create table");
    sqlx::query("INSERT INTO legacy_read (id, name) VALUES (1, 'ok')")
        .execute(&pool)
        .await
        .expect("seed row");

    std::env::set_var("DS_TEST_MYSQL55_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql55",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_TEST_MYSQL55_PW".into(),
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
        .expect("register mysql 5.5");
    let result = handle
        .adapter()
        .execute_readonly(
            "SELECT id, name FROM legacy_read",
            QueryLimits {
                max_rows: 10,
                max_bytes: 5 * 1024 * 1024,
            },
        )
        .await
        .expect("read on MySQL 5.5 must not fail on READ ONLY");
    assert_eq!(result.row_count, 1);
    assert_eq!(result.rows[0][0].as_i64(), Some(1));

    let report = registry
        .health_check("mysql55")
        .await
        .expect("health check");
    assert_eq!(report.status, HealthStatus::Healthy);
    let version = report.server_version.expect("mysql55 server version");
    assert!(version.starts_with("5.5."), "unexpected version {version}");
}

/// §47.4 / §20.5: transaction compatibility on MySQL 5.5 must cover the write
/// paths too: P1 autocommit (`START TRANSACTION` simple protocol) and P2b
/// session transactions (`BEGIN` / `COMMIT` sent as ordinary statements).
#[tokio::test]
#[ignore = "requires Docker (testcontainers) and the mysql:5.5 image"]
async fn mysql55_privileged_writes_and_session_transactions() {
    let (_container, host, port) = start_mysql55().await;

    let admin_url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    sqlx::query("CREATE TABLE legacy_write (id INT PRIMARY KEY)")
        .execute(&pool)
        .await
        .expect("create table");

    std::env::set_var("DS_TEST_MYSQL55_WRITE_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql55-write",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_TEST_MYSQL55_WRITE_PW".into(),
        },
    );
    spec.host = Some(host);
    spec.port = Some(port);
    spec.database = Some("test".into());
    spec.username = Some("root".into());
    spec.readonly = false;
    spec.write_enabled = true;
    spec.pool = pool_config();

    let handle = registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register writable mysql 5.5");
    let write = handle.write_adapter().expect("write pool");

    // P1: autocommit wraps one statement in START TRANSACTION / COMMIT.
    let outcome = write
        .execute_statement("INSERT INTO legacy_write (id) VALUES (10)", false, 4096)
        .await
        .expect("autocommit write on MySQL 5.5");
    assert_eq!(outcome.rows_affected, 1);

    // P2b: BEGIN / COMMIT are ordinary statements on a pinned session.
    let mut session = write.begin_session().await.expect("open session");
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN on MySQL 5.5");
    session
        .execute("INSERT INTO legacy_write (id) VALUES (11)", false, 4096)
        .await
        .expect("write inside session");
    session
        .execute("COMMIT", false, 4096)
        .await
        .expect("COMMIT on MySQL 5.5");

    // SAVEPOINT / ROLLBACK TO SAVEPOINT on 5.5: partial rollback keeps the
    // transaction (and the earlier insert) alive.
    session
        .execute("BEGIN", false, 4096)
        .await
        .expect("BEGIN before SAVEPOINT on MySQL 5.5");
    session
        .execute("INSERT INTO legacy_write (id) VALUES (12)", false, 4096)
        .await
        .expect("write before SAVEPOINT on 5.5");
    session
        .execute("SAVEPOINT sp1", false, 4096)
        .await
        .expect("SAVEPOINT on MySQL 5.5");
    session
        .execute("INSERT INTO legacy_write (id) VALUES (13)", false, 4096)
        .await
        .expect("write after SAVEPOINT on 5.5");
    session
        .execute("ROLLBACK TO SAVEPOINT sp1", false, 4096)
        .await
        .expect("ROLLBACK TO SAVEPOINT on MySQL 5.5");
    session
        .execute("INSERT INTO legacy_write (id) VALUES (14)", false, 4096)
        .await
        .expect("write after partial rollback on 5.5");
    session
        .execute("COMMIT", false, 4096)
        .await
        .expect("COMMIT after savepoint rollback on 5.5");

    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM legacy_write ORDER BY id")
        .fetch_all(&pool)
        .await
        .expect("read back");
    assert_eq!(ids, vec![10, 11, 12, 14]);
}

/// MySQL 5.5 parity for the metadata surface, write-path DDL / multi-result
/// `CALL`, and the empty-default-database error.
#[tokio::test]
#[ignore = "requires Docker (testcontainers) and the mysql:5.5 image"]
async fn mysql55_metadata_ddl_and_default_schema() {
    let (_container, host, port) = start_mysql55().await;
    let admin_url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&admin_url)
        .await
        .expect("connect to seed");
    for stmt in [
        "CREATE TABLE `images-keyword` (id INT PRIMARY KEY, `odd name` VARCHAR(16) COMMENT 'odd column', note VARCHAR(32))",
        "CREATE TABLE child (id INT PRIMARY KEY, parent_id INT, \
         CONSTRAINT fk_parent FOREIGN KEY (parent_id) REFERENCES `images-keyword`(id))",
        "CREATE INDEX child_parent_idx ON child(parent_id)",
        "CREATE TABLE `函数说明` (id INT)",
        "INSERT INTO `images-keyword` (id, `odd name`, note) VALUES (1, 'x', 'n')",
    ] {
        sqlx::query(stmt)
            .execute(&pool)
            .await
            .expect("seed MySQL 5.5 metadata");
    }

    std::env::set_var("DS_TEST_MYSQL55_META_PW", "");
    let registry = DataSourceRegistry::new();
    let mut spec = DataSourceSpec::new(
        "mysql55-meta",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "DS_TEST_MYSQL55_META_PW".into(),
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
        .expect("register mysql 5.5 metadata");
    let tables = handle
        .adapter()
        .list_tables(Some("test"))
        .await
        .expect("list tables on 5.5");
    assert!(tables.iter().any(|t| t.name == "images-keyword"));

    let described = handle
        .adapter()
        .describe_table(Some("test"), "images-keyword")
        .await
        .expect("describe weird name on 5.5");
    assert!(described
        .columns
        .iter()
        .any(|c| c.name == "odd name" && c.comment.as_deref() == Some("odd column")));
    assert!(described
        .columns
        .iter()
        .any(|c| c.name == "id" && c.primary_key));

    let child = handle
        .adapter()
        .describe_table(Some("test"), "child")
        .await
        .expect("describe child on 5.5");
    assert_eq!(child.foreign_keys[0].referenced_table, "images-keyword");
    assert!(child.indexes.iter().any(|i| i.name == "child_parent_idx"));
    assert!(handle
        .adapter()
        .describe_table(Some("test"), "函数说明")
        .await
        .is_ok());

    let sampled = handle
        .adapter()
        .sample_data(Some("test"), "images-keyword", 5)
        .await
        .expect("sample on 5.5");
    assert_eq!(sampled.row_count, 1);

    let stats = handle
        .adapter()
        .table_stats(Some("test"), "images-keyword", true)
        .await
        .expect("stats + checksum on 5.5");
    assert_eq!(stats.table, "images-keyword");
    assert!(stats.engine.is_some());
    assert!(stats.checksum.is_some(), "{stats:?}");

    let (matches, _) = handle
        .adapter()
        .search_schema_page("images-k", 10, 0)
        .await
        .expect("search on 5.5");
    assert!(matches.iter().any(|m| m.table == "images-keyword"));

    // Write-path DDL and CALL both rely on the simple protocol on 5.5.
    let mut writer_spec = spec.clone();
    writer_spec.id = "mysql55-meta-write".into();
    writer_spec.readonly = false;
    writer_spec.write_enabled = true;
    let writer = registry
        .register_from_spec(&writer_spec, &EnvResolver)
        .await
        .expect("register writable 5.5");
    let write = writer.write_adapter().expect("write pool");
    write
        .execute_statement(
            "CREATE PROCEDURE tx_proc_55() BEGIN SELECT 41 AS first_set; SELECT 42 AS second_set; END",
            false,
            5 * 1024 * 1024,
        )
        .await
        .expect("CREATE PROCEDURE through the write path on 5.5");
    let called = write
        .execute_statement("CALL tx_proc_55()", true, 5 * 1024 * 1024)
        .await
        .expect("CALL through the write path on 5.5");
    assert_eq!(called.columns, vec!["first_set".to_string()]);
    assert_eq!(called.rows[0][0].as_i64(), Some(41));
    assert_eq!(called.additional_result_sets, 1);

    // A DSN without a database must fail with an actionable error, not a raw
    // MySQL "no database selected".
    let mut no_db = spec.clone();
    no_db.id = "mysql55-nodb".into();
    no_db.database = None;
    let nodb = registry
        .register_from_spec(&no_db, &EnvResolver)
        .await
        .expect("register db-less 5.5");
    let err = nodb
        .adapter()
        .list_tables(None)
        .await
        .expect_err("a schema-less call without a default database must fail");
    assert!(
        matches!(&err, PlatformError::BadRequest(msg) if msg.starts_with("missing_default_schema")),
        "{err}"
    );
}
