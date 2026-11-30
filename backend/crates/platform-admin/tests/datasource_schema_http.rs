//! §52 `GET /datasources/{id}/schema` over the real router + real PostgreSQL.
//!
//! The data source under test is a temporary SQLite file (fast, real metadata),
//! while the platform state lives in `TEST_DATABASE_URL`.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, TenantRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::str::FromStr;
use tower::ServiceExt;

use support::{build_state, live_pool, TEST_TENANT};

async fn call(app: &Router, path: &str, bearer: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::empty())
        .expect("request should build");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router should respond");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should collect");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn ensure_tenant(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
}

/// Temporary SQLite database with the given tables (all get id/name columns).
async fn sqlite_file(tables: &[&str]) -> (std::path::PathBuf, String) {
    let path =
        std::env::temp_dir().join(format!("schema52-{}.sqlite", uuid::Uuid::new_v4().simple()));
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(opts)
        .await
        .expect("create sqlite file");
    for table in tables {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {table} (id INTEGER PRIMARY KEY, name TEXT NOT NULL)"
        )))
        .execute(&pool)
        .await
        .expect("create table");
    }
    pool.close().await;
    let database = path.to_string_lossy().to_string();
    (path, database)
}

async fn create_source(app: &Router, admin: &str, id: &str, database: &str) {
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/datasources")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "id": id,
                "name": id,
                "db_type": "sqlite",
                "database": database,
                "credential_ref": { "type": "env", "var": "S52_UNUSED" },
                "readonly": true
            })
            .to_string(),
        ))
        .expect("request should build");
    let response = app.clone().oneshot(request).await.expect("respond");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn default_schema_returns_tables_and_columns_with_cursor_pages() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s52-admin", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();
    let (path, database) = sqlite_file(&["users", "orders"]).await;
    let id = format!("s52-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    create_source(&harness.app, &admin, &id, &database).await;

    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["schema"], "main", "{envelope}");
    assert_eq!(data["truncated"], false);
    let tables = data["tables"].as_array().expect("tables");
    assert_eq!(tables.len(), 2, "{envelope}");
    assert_eq!(tables[0]["name"], "orders");
    assert_eq!(tables[1]["name"], "users");
    let columns = tables[1]["columns"].as_array().expect("columns");
    let names: Vec<&str> = columns
        .iter()
        .filter_map(|column| column["name"].as_str())
        .collect();
    assert_eq!(names, vec!["id", "name"], "{envelope}");
    assert!(columns
        .iter()
        .all(|column| column["data_type"].as_str().is_some_and(|t| !t.is_empty())));

    // Page 1 of 1 table, then follow next_cursor.
    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema?limit=1"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert_eq!(envelope["data"]["truncated"], true, "{envelope}");
    assert_eq!(envelope["data"]["next_cursor"], "orders", "{envelope}");
    let cursor = envelope["data"]["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema?limit=1&cursor={cursor}"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let tables = envelope["data"]["tables"].as_array().expect("tables");
    assert_eq!(tables.len(), 1, "{envelope}");
    assert_eq!(tables[0]["name"], "users");
    assert_eq!(envelope["data"]["truncated"], false);

    // §52 `tables=` restricts the page to the referenced tables only.
    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema?tables=users,missing"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let tables = envelope["data"]["tables"].as_array().expect("tables");
    assert_eq!(tables.len(), 1, "{envelope}");
    assert_eq!(tables[0]["name"], "users");

    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn table_catalog_lists_tables_without_columns() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s53-admin", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();
    let (path, database) = sqlite_file(&["users", "orders"]).await;
    let id = format!("s53-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    create_source(&harness.app, &admin, &id, &database).await;

    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/tables"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["schemas"], serde_json::json!(["main"]), "{envelope}");
    assert_eq!(data["truncated"], false);
    let tables = data["tables"].as_array().expect("tables");
    assert_eq!(tables.len(), 2, "{envelope}");
    assert_eq!(tables[0]["schema"], "main");
    assert_eq!(tables[0]["name"], "orders");
    assert_eq!(tables[1]["name"], "users");

    let other = harness
        .auth
        .issue_token("s53-other", "another-tenant", Role::Admin, Vec::new())
        .unwrap();
    let (status, _) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/tables"),
        &other,
    )
    .await;
    assert_eq!(status.as_u16(), 404);

    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn cross_tenant_is_404_and_denied_grant_is_403() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s52-admin2", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();
    let (path, database) = sqlite_file(&["users"]).await;
    let id = format!("s52-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    create_source(&harness.app, &admin, &id, &database).await;

    let other_tenant = harness
        .auth
        .issue_token("s52-other", "another-tenant", Role::Admin, Vec::new())
        .unwrap();
    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema"),
        &other_tenant,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "{envelope}");

    // Explicit datasource-scope allow-list that excludes this source → 403.
    // A viewer has `datasource:read` but no admin bypass for datasource grants.
    let denied = harness
        .auth
        .issue_token(
            "s52-denied",
            TEST_TENANT,
            Role::Viewer,
            vec!["someone-else".into()],
        )
        .unwrap();
    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema"),
        &denied,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "{envelope}");

    let (status, _) = call(
        &harness.app,
        &format!("/api/v1/datasources/{}/schema", uuid::Uuid::new_v4()),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 404);

    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn missing_schema_is_400_and_unregistered_pool_is_500() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s52-admin3", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();
    let (path, database) = sqlite_file(&["users"]).await;
    let id = format!("s52-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    create_source(&harness.app, &admin, &id, &database).await;

    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/schema?schema=missing"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("missing_schema"),
        "{envelope}"
    );

    // A persisted row whose pool was never registered → 500 (editor falls back).
    let orphan = format!(
        "s52-orphan-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, $1, 'sqlite', '{\"type\":\"env\",\"var\":\"S52_UNUSED\"}', '{}')",
    )
    .bind(&orphan)
    .bind(TEST_TENANT)
    .execute(&pool)
    .await
    .expect("insert orphan");
    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{orphan}/schema"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 500, "{envelope}");

    sqlx::query("DELETE FROM datasources WHERE id = $1")
        .bind(&orphan)
        .execute(&pool)
        .await
        .unwrap();
    let _ = std::fs::remove_file(path);
}
fn password_from_url(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or("")
        .split('@')
        .next()
        .unwrap_or("")
        .split_once(':')
        .map(|(_, password)| password.to_string())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn create_pg_source(
    app: &Router,
    admin: &str,
    id: &str,
    host: &str,
    port: u16,
    database: &str,
    username: &str,
    password: &str,
) {
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/datasources")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "id": id,
                "name": id,
                "db_type": "postgres",
                "host": host,
                "port": port,
                "database": database,
                "username": username,
                "password": password,
                "readonly": true
            })
            .to_string(),
        ))
        .expect("request should build");
    let response = app.clone().oneshot(request).await.expect("respond");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn table_catalog_includes_non_default_schemas() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s53-pg", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();

    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL");
    let options = sqlx::postgres::PgConnectOptions::from_str(&url).expect("pg url");
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let suffix = &suffix[..8];
    let schema_a = format!("s53a_{suffix}");
    let schema_b = format!("s53b_{suffix}");
    for schema in [&schema_a, &schema_b] {
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&pool)
            .await
            .expect("create schema");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {schema}.t_one (id INT)"
        )))
        .execute(&pool)
        .await
        .expect("create table");
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE {schema_b}.t_two (id INT)"
    )))
    .execute(&pool)
    .await
    .expect("create table");

    let id = format!("s53-pg-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    create_pg_source(
        &harness.app,
        &admin,
        &id,
        options.get_host(),
        options.get_port(),
        options.get_database().expect("database"),
        options.get_username(),
        &password_from_url(&url),
    )
    .await;

    let (status, envelope) = call(
        &harness.app,
        &format!("/api/v1/datasources/{id}/tables"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let schemas = envelope["data"]["schemas"].as_array().expect("schemas");
    for schema in [&schema_a, &schema_b] {
        assert!(
            schemas.iter().any(|value| value == schema),
            "missing schema {schema}: {envelope}"
        );
    }
    let tables = envelope["data"]["tables"].as_array().expect("tables");
    let has = |schema: &str, table: &str| {
        tables
            .iter()
            .any(|item| item["schema"] == schema && item["name"] == table)
    };
    assert!(has(&schema_a, "t_one"), "{envelope}");
    assert!(has(&schema_b, "t_one"), "{envelope}");
    assert!(has(&schema_b, "t_two"), "{envelope}");

    for schema in [&schema_a, &schema_b] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .expect("drop schema");
    }
    sqlx::query("DELETE FROM datasources WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .expect("cleanup datasource");
}
