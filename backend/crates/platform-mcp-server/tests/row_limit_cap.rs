//! BE-04 acceptance: a result larger than `Limits::max_rows` is truncated to the
//! cap and flagged `truncated: true` even when the caller passes no `limit`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use platform_core::{DatabaseType, Role, TenantContext};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_mcp_server::{DatabaseTools, Limits};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_db_path() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!("mcp_cap_test_{}_{}.db", std::process::id(), n));
    let _ = std::fs::remove_file(&path);
    path
}

async fn registry() -> Arc<DataSourceRegistry> {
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
    spec.readonly = false;
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("sqlite registry should register");
    registry
}

#[tokio::test]
async fn result_over_max_rows_is_truncated_and_flagged() {
    let tools = DatabaseTools::new(
        registry().await,
        Limits {
            max_rows: 1000,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: false,
        },
    );
    let ctx = TenantContext::new("t1", Role::Viewer);

    // 1500 rows via a recursive CTE — no table required.
    let sql = "WITH RECURSIVE seq(n) AS (\
        SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 1500\
    ) SELECT n FROM seq";

    let out = tools
        .call(
            &ctx,
            "local_execute_query",
            &serde_json::json!({ "sql": sql }),
        )
        .await
        .expect("query should succeed");

    assert_eq!(out["row_count"], 1000);
    assert_eq!(out["truncated"], true);
}
