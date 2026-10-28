//! M12 P1: the privileged write tool (docs/interfaces.md section 20).
//!
//! Pins down the four gates that keep it invisible, and proves the writable
//! path really writes (the read-only pool keeps refusing) through SQLite.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use platform_core::{
    DatabaseType, GrantStore, PolicyStore, PolicyTable, Role, TenantContext, ToolPolicy,
};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_mcp_server::{DatabaseTools, Limits, WRITE_TOOL};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_db_path() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!("mcp_write_test_{}_{}.db", std::process::id(), n));
    let _ = std::fs::remove_file(&path);
    path
}

async fn registry(write_enabled: bool) -> Arc<DataSourceRegistry> {
    let path = temp_db_path();
    let registry = Arc::new(DataSourceRegistry::new());
    let mut spec = DataSourceSpec::new(
        "local",
        "t1",
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "MCP_TEST_UNUSED".into(),
        },
    );
    spec.database = Some(path.to_string_lossy().to_string());
    // Read-write at the driver level either way; the gate under test is
    // `write_enabled`, not the storage permission.
    spec.readonly = false;
    spec.write_enabled = write_enabled;
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("sqlite registry should register");
    registry
}

fn policies(enabled: bool) -> PolicyStore {
    let mut table = PolicyTable::new();
    table.insert(
        "t1",
        "local",
        WRITE_TOOL,
        ToolPolicy {
            enabled,
            ..ToolPolicy::default()
        },
    );
    let store = PolicyStore::new();
    store.replace(table);
    store
}

fn build(registry: Arc<DataSourceRegistry>, global: bool, policies: PolicyStore) -> DatabaseTools {
    DatabaseTools::new(
        registry,
        Limits {
            max_rows: 100,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: global,
        },
    )
    .with_policies(policies)
    .with_grants(GrantStore::new())
}

fn listed(tools: &DatabaseTools, ctx: &TenantContext) -> Vec<String> {
    tools.list(ctx).into_iter().map(|t| t.name).collect()
}

#[tokio::test]
async fn privileged_tool_hidden_unless_all_four_gates_pass() {
    let admin = TenantContext::new("t1", Role::Admin);
    let viewer = TenantContext::new("t1", Role::Viewer);
    let name = format!("local_{WRITE_TOOL}");

    // Gate 1: global switch off (everything else on).
    let tools = build(registry(true).await, false, policies(true));
    assert!(!listed(&tools, &admin).contains(&name));

    // Gate 2: the data source did not opt in.
    let tools = build(registry(false).await, true, policies(true));
    assert!(!listed(&tools, &admin).contains(&name));

    // Gate 3: no db:write (viewer).
    let tools = build(registry(true).await, true, policies(true));
    assert!(!listed(&tools, &viewer).contains(&name));

    // Gate 4: no explicit policy.
    let tools = build(registry(true).await, true, PolicyStore::new());
    assert!(!listed(&tools, &admin).contains(&name));

    // All four: visible.
    let tools = build(registry(true).await, true, policies(true));
    assert!(listed(&tools, &admin).contains(&name));

    // A direct call while hidden is a 404, never a probe.
    let tools = build(registry(true).await, false, policies(true));
    let err = tools
        .call(
            &admin,
            &name,
            &serde_json::json!({ "sql": "CREATE TABLE t (id INTEGER)" }),
        )
        .await
        .expect_err("hidden tool must not run");
    assert!(matches!(err, platform_core::PlatformError::ToolNotFound(_)));
}

#[tokio::test]
async fn privileged_call_writes_through_the_write_pool() {
    let admin = TenantContext::new("t1", Role::Admin);
    let tools = build(registry(true).await, true, policies(true));

    let out = tools
        .call(
            &admin,
            &format!("local_{WRITE_TOOL}"),
            &serde_json::json!({
                "sql": "CREATE TABLE w (id INTEGER); INSERT INTO w VALUES (1), (2);"
            }),
        )
        .await
        .expect("write should succeed");

    assert_eq!(out["committed"], "all");
    let statements = out["statements"].as_array().expect("statements array");
    assert_eq!(statements.len(), 2);
    assert_eq!(statements[0]["kind"], "ddl");
    assert_eq!(statements[1]["kind"], "dml");
    assert_eq!(statements[1]["rows_affected"], 2);

    // Read it back through the read-only tool: the write really landed.
    let rows = tools
        .call(
            &admin,
            "local_execute_query",
            &serde_json::json!({ "sql": "SELECT id FROM w ORDER BY id" }),
        )
        .await
        .expect("read should succeed");
    assert_eq!(rows["row_count"], 2);
}

#[tokio::test]
async fn privileged_call_refuses_transactions_and_host_capabilities() {
    let admin = TenantContext::new("t1", Role::Admin);
    let tools = build(registry(true).await, true, policies(true));
    let name = format!("local_{WRITE_TOOL}");

    let tcl = tools
        .call(&admin, &name, &serde_json::json!({ "sql": "BEGIN" }))
        .await
        .expect_err("P1 refuses transaction control");
    assert!(
        tcl.to_string().contains("TransactionControlUnsupported"),
        "{tcl}"
    );

    let attach = tools
        .call(
            &admin,
            &name,
            &serde_json::json!({ "sql": "ATTACH DATABASE '/tmp/escape.db' AS esc" }),
        )
        .await
        .expect_err("ATTACH is a host capability");
    assert!(attach.to_string().contains("ATTACH"), "{attach}");
}

#[tokio::test]
async fn privileged_tool_needs_an_enabled_policy_not_just_a_configured_one() {
    let admin = TenantContext::new("t1", Role::Admin);
    let tools = build(registry(true).await, true, policies(false));
    assert!(!listed(&tools, &admin).contains(&format!("local_{WRITE_TOOL}")));
}
