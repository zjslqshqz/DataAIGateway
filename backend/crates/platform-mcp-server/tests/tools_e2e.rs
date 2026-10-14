//! End-to-end: register a real SQLite data source and drive it through the
//! tool layer (registry -> adapter -> SQL guard -> limits).

use std::sync::Arc;

use platform_core::{DatabaseType, PlatformError, Role, TenantContext};
use platform_datasource::{
    CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver, PoolConfig,
};
use platform_mcp_server::{DatabaseTools, Limits};

async fn registry_with_sqlite(path: &str) -> Arc<DataSourceRegistry> {
    let registry = Arc::new(DataSourceRegistry::new());
    let mut spec = DataSourceSpec::new(
        "demo",
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "UNUSED".into(),
        },
    );
    spec.database = Some(path.to_string());
    spec.readonly = false;
    spec.pool = PoolConfig {
        max_connections: 1,
        acquire_timeout_secs: 5,
    };
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("sqlite source should register");
    registry
}

#[tokio::test]
async fn end_to_end_sqlite_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e2e.db");
    let path_str = path.to_string_lossy().to_string();

    // Seed the database out of band.
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path_str)
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO items (name) VALUES ('alpha'), ('beta')")
            .execute(&pool)
            .await
            .unwrap();
    }

    let tools = DatabaseTools::new(registry_with_sqlite(&path_str).await, Limits::default());
    let ctx = TenantContext::new("t1", Role::Viewer);

    // One tool per base name, namespaced by the data source id.
    let names: Vec<String> = tools.list(&ctx).into_iter().map(|t| t.name).collect();
    assert_eq!(names.len(), 6);
    assert!(names.contains(&"demo_list_tables".to_string()));
    assert!(names.contains(&"demo_execute_query".to_string()));

    // list_tables sees the seeded table.
    let tables = tools
        .call(&ctx, "demo_list_tables", &serde_json::json!({}))
        .await
        .unwrap();
    assert!(tables
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "items"));

    // A read-only query runs and returns rows.
    let result = tools
        .call(
            &ctx,
            "demo_execute_query",
            &serde_json::json!({ "sql": "SELECT name FROM items ORDER BY name" }),
        )
        .await
        .unwrap();
    assert_eq!(result["row_count"], serde_json::json!(2));

    // A write is rejected by the guard before touching the database.
    let err = tools
        .call(
            &ctx,
            "demo_execute_query",
            &serde_json::json!({ "sql": "DELETE FROM items" }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PlatformError::SqlRejected(_)));

    // The row limit is honoured.
    let bounded = tools
        .call(
            &ctx,
            "demo_execute_query",
            &serde_json::json!({ "sql": "SELECT name FROM items", "limit": 1 }),
        )
        .await
        .unwrap();
    assert_eq!(bounded["row_count"], serde_json::json!(1));

    // Tenant scoping: a principal restricted to another data source is refused.
    let mut scoped = TenantContext::new("t1", Role::Viewer);
    scoped.datasource_ids = vec!["other".into()];
    assert!(tools
        .call(&scoped, "demo_list_tables", &serde_json::json!({}))
        .await
        .is_err());
    assert!(tools.list(&scoped).is_empty());

    // Unknown tool name.
    assert!(tools
        .call(&ctx, "does_not_exist", &serde_json::json!({}))
        .await
        .is_err());
}
