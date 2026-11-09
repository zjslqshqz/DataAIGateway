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
        "t1",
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
    assert_eq!(names.len(), 11);
    assert!(names.contains(&"demo_list_tables".to_string()));
    assert!(names.contains(&"demo_execute_query".to_string()));
    assert!(names.contains(&"demo_inspect_metadata".to_string()));
    assert!(names.contains(&"demo_sample_tables".to_string()));
    assert!(names.contains(&"demo_table_stats".to_string()));
    assert!(names.contains(&"demo_schema_snapshot".to_string()));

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

/// §16.2: a declared `output_schema` must match the real `structured_content` —
/// top-level type equal, and object results covered by the declared properties.
fn assert_output_schema_matches(schema: &serde_json::Value, value: &serde_json::Value) {
    let declared = schema
        .get("type")
        .and_then(|t| t.as_str())
        .expect("output_schema declares a top-level type");
    let actual = match value {
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Null => "null",
    };
    assert_eq!(declared, actual, "top-level type mismatch for {value}");

    match value {
        serde_json::Value::Object(map) => {
            let props = schema
                .get("properties")
                .and_then(|p| p.as_object())
                .unwrap_or_else(|| panic!("object output_schema needs properties: {schema}"));
            for key in map.keys() {
                assert!(
                    props.contains_key(key),
                    "output_schema is missing property `{key}`: {schema}"
                );
            }
        }
        serde_json::Value::Array(items) => {
            if let Some(serde_json::Value::Object(map)) = items.iter().find(|item| item.is_object())
            {
                let props = schema
                    .get("items")
                    .and_then(|i| i.get("properties"))
                    .and_then(|p| p.as_object())
                    .unwrap_or_else(|| panic!("array items schema needs properties: {schema}"));
                for key in map.keys() {
                    assert!(
                        props.contains_key(key),
                        "items schema missing `{key}`: {schema}"
                    );
                }
            }
        }
        _ => {}
    }
}

/// §16.2: every tool's declared `output_schema` matches the value it actually
/// returns from a real SQLite data source.
#[tokio::test]
async fn every_tool_output_schema_matches_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schema.db");
    let path_str = path.to_string_lossy().to_string();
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
    let specs = tools.list(&ctx);
    assert_eq!(specs.len(), 11);

    let calls: [(&str, serde_json::Value); 11] = [
        ("list_schemas", serde_json::json!({})),
        ("list_tables", serde_json::json!({})),
        ("describe_table", serde_json::json!({"table": "items"})),
        (
            "execute_query",
            serde_json::json!({"sql": "SELECT name FROM items"}),
        ),
        ("sample_data", serde_json::json!({"table": "items"})),
        ("search_schema", serde_json::json!({"keyword": "item"})),
        ("search_schema_page", serde_json::json!({"keyword": "item"})),
        ("inspect_metadata", serde_json::json!({"tables": ["items"]})),
        ("sample_tables", serde_json::json!({"tables": ["items"]})),
        ("table_stats", serde_json::json!({"table": "items"})),
        ("schema_snapshot", serde_json::json!({"tables": ["items"]})),
    ];

    for (base, args) in calls {
        let name = format!("demo_{base}");
        let spec = specs
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("`{name}` should be listed"));
        let schema = spec
            .output_schema
            .as_ref()
            .unwrap_or_else(|| panic!("`{name}` declares an output_schema"));
        let value = tools.call(&ctx, &name, &args).await.unwrap();
        assert_output_schema_matches(schema, &value);
    }
}
