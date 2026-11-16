//! Tools-layer chain on a real MySQL:
//! `McpRouter -> DatasourceToolBackend -> DatabaseTools -> adapter`.
//!
//! Covers:
//! * `execute_query` reading `information_schema` with an empty allow-list (§49);
//! * tool policy (max_rows ceiling, disabled tool hidden / direct call rejected);
//! * audit records written by the shared `ToolGovernor` (ok + rejected).
//!
//! `#[ignore]` — needs Docker. Run:
//!   PLATFORM_TESTCONTAINERS_HOST=127.0.0.1 PLATFORM_TESTCONTAINERS_MYSQL_PORT=8080 \
//!     cargo test -p platform-gateway --test mysql_tools_live -- --ignored --test-threads=1
//! The 5.5 variant uses `PLATFORM_TESTCONTAINERS_MYSQL55_PORT`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use platform_core::{
    AppConfig, DatabaseType, GrantStore, HotReloadConfig, PlatformError, PolicyStore, PolicyTable,
    Role, TenantContext, ToolPolicy,
};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_gateway::middleware::{status, AuditRecord, AuditSink, ToolGovernor};
use platform_gateway::{DatasourceToolBackend, McpRouter};
use platform_mcp_server::{DatabaseTools, Limits};
use serde_json::{json, Value};
use testcontainers_modules::testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{
    ContainerAsync, ContainerRequest, GenericImage, Image, ImageExt,
};

#[derive(Default)]
struct RecordingSink {
    records: Mutex<Vec<AuditRecord>>,
}

#[async_trait]
impl AuditSink for RecordingSink {
    async fn record(&self, record: AuditRecord) -> Result<(), PlatformError> {
        self.records.lock().unwrap().push(record);
        Ok(())
    }
}

fn config() -> AppConfig {
    AppConfig::from_yaml(
        r#"
database:
  url: "mysql://127.0.0.1/test"
  max_connections: 2
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
audit:
  enabled: true
"#,
    )
    .expect("test config")
}

fn fixed_port<I: Image>(request: ContainerRequest<I>, port: u16, env: &str) -> ContainerRequest<I> {
    match std::env::var(env).ok().and_then(|v| v.trim().parse().ok()) {
        Some(host) => request.with_mapped_port(host, port.tcp()),
        None => request,
    }
}

async fn host_of<I: Image>(container: &ContainerAsync<I>) -> String {
    if let Ok(host) = std::env::var("PLATFORM_TESTCONTAINERS_HOST") {
        if !host.trim().is_empty() {
            return host;
        }
    }
    container
        .get_host()
        .await
        .expect("container host")
        .to_string()
}

async fn start_mysql(tag: &str, port_env: &str) -> (ContainerAsync<GenericImage>, String, u16) {
    let image = GenericImage::new("mysql", tag)
        .with_exposed_port(3306.tcp())
        .with_wait_for(WaitFor::message_on_either_std("port: 3306"))
        .with_env_var("MYSQL_ALLOW_EMPTY_PASSWORD", "yes")
        .with_env_var("MYSQL_DATABASE", "test");
    let container = fixed_port(image, 3306, port_env)
        .start()
        .await
        .expect("start mysql");
    let host = host_of(&container).await;
    let port = container
        .get_host_port_ipv4(3306)
        .await
        .expect("mysql port");
    (container, host, port)
}

async fn run_tools_chain(tag: &str, port_env: &str) {
    let (_container, host, port) = start_mysql(tag, port_env).await;
    let url = format!("mysql://root@{host}:{port}/test");
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to seed");
    sqlx::query("CREATE TABLE probe (id INT PRIMARY KEY)")
        .execute(&pool)
        .await
        .expect("create probe");
    for id in 1..=5 {
        sqlx::query("INSERT INTO probe (id) VALUES (?)")
            .bind(id)
            .execute(&pool)
            .await
            .expect("seed probe");
    }

    std::env::set_var("GATEWAY_MYSQL_TEST_PW", "");
    let registry = Arc::new(DataSourceRegistry::new());
    let mut spec = DataSourceSpec::new(
        "mysql",
        "t1",
        DatabaseType::Mysql,
        CredentialRef::Env {
            var: "GATEWAY_MYSQL_TEST_PW".into(),
        },
    );
    spec.host = Some(host);
    spec.port = Some(port);
    spec.database = Some("test".into());
    spec.username = Some("root".into());
    spec.readonly = true;
    spec.pool = platform_datasource::PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    };
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register mysql");

    // Policy: cap execute_query at 2 rows. Disabled-policy assertions below
    // reuse the same shared store.
    let policies = PolicyStore::new();
    let mut table = PolicyTable::new();
    table.insert(
        "t1",
        "mysql",
        "execute_query",
        ToolPolicy {
            max_rows: Some(2),
            ..ToolPolicy::default()
        },
    );
    policies.replace(table);

    let tools = DatabaseTools::new(
        registry.clone(),
        Limits {
            max_rows: 100,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: false,
        },
    )
    .with_policies(policies.clone())
    .with_grants(GrantStore::new());
    let sink = Arc::new(RecordingSink::default());
    let governor = Arc::new(ToolGovernor::new(
        HotReloadConfig::new(config()),
        sink.clone() as Arc<dyn AuditSink>,
        policies.clone(),
    ));
    let router = McpRouter::with_backend(Vec::new(), Arc::new(DatasourceToolBackend::new(tools)))
        .with_governor(governor);
    let ctx = TenantContext::new("t1", Role::Admin);
    assert_eq!(router.backend_count(), 1);

    // 1) §49: empty allow-list may read information_schema through execute_query.
    let value: Value = router
        .dispatch(
            "mysql_execute_query",
            json!({
                "sql": "SELECT table_name FROM information_schema.tables \
                        WHERE table_schema = 'test' AND table_name = 'probe'"
            }),
            &ctx,
        )
        .await
        .expect("information_schema read through execute_query");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "{value}");
    assert_eq!(rows[0][0], json!("probe"));

    // 2) Policy max_rows=2 caps a 5-row projection.
    let value = router
        .dispatch(
            "mysql_execute_query",
            json!({ "sql": "SELECT id FROM probe ORDER BY id" }),
            &ctx,
        )
        .await
        .expect("policy-limited query");
    assert_eq!(value["rows"].as_array().expect("rows").len(), 2);
    assert_eq!(value["truncated"], json!(true));

    // 3) Other system schemas stay denied.
    let denied = router
        .dispatch(
            "mysql_execute_query",
            json!({ "sql": "SELECT * FROM mysql.user" }),
            &ctx,
        )
        .await;
    assert!(denied.is_err(), "mysql.user must stay blocked: {denied:?}");

    // 4) Audit: two ok + one rejected, with the resolved target and row counts.
    {
        let records = sink.records.lock().unwrap();
        assert_eq!(records.len(), 3, "{:?}", records.len());
        assert_eq!(records[0].status, status::OK);
        assert_eq!(records[0].tool_name, "mysql_execute_query");
        assert_eq!(records[0].datasource_id.as_deref(), Some("mysql"));
        assert_eq!(records[0].result_rows, Some(1));
        assert!(records[0].duration_ms < 15_000);
        assert_eq!(records[1].status, status::OK);
        assert_eq!(records[1].result_rows, Some(2));
        assert_eq!(records[2].status, status::REJECTED);
        assert_eq!(records[2].result_rows, None);
    }

    // 5) Disabled policy hides the tool; direct dispatch is "not found".
    let mut disabled = PolicyTable::new();
    disabled.insert(
        "t1",
        "mysql",
        "execute_query",
        ToolPolicy {
            enabled: false,
            ..ToolPolicy::default()
        },
    );
    policies.replace(disabled);
    assert!(
        !router
            .list_tools(&ctx)
            .iter()
            .any(|tool| tool.name == "mysql_execute_query"),
        "disabled execute_query must disappear from tools/list"
    );
    assert!(router
        .dispatch("mysql_execute_query", json!({ "sql": "SELECT 1" }), &ctx)
        .await
        .is_err());
}

#[tokio::test]
#[ignore = "requires Docker and the mysql:8.1 image"]
async fn mysql8_tools_execute_query_policy_and_audit() {
    run_tools_chain("8.1", "PLATFORM_TESTCONTAINERS_MYSQL_PORT").await;
}

#[tokio::test]
#[ignore = "requires Docker and the mysql:5.5 image"]
async fn mysql55_tools_execute_query_policy_and_audit() {
    run_tools_chain("5.5", "PLATFORM_TESTCONTAINERS_MYSQL55_PORT").await;
}
