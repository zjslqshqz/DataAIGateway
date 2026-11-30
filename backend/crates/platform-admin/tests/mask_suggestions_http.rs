//! HTTP regression for §55 rule-based mask suggestions.
//!
//! Real router + real PostgreSQL metadata DB + a local SQLite source. Skipped
//! when `TEST_DATABASE_URL` is unset, matching the other admin suites.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{DatabaseType, Grant, GrantKind, GrantStore, GrantTable, Role};
use platform_datasource::{CredentialRef, DataSourceSpec, EnvResolver, PoolConfig};
use platform_storage::{NewTenant, TenantRepo};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, token, Harness, TEST_TENANT};

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"));
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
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

async fn insert_source(pool: &PgPool, tenant: &str, id: &str, database: &str) {
    sqlx::query(
        "INSERT INTO datasources \
         (id, tenant_id, name, db_type, database, credential_ref, pool_config) \
         VALUES ($1, $2, $1, 'sqlite', $3, \
                 '{\"type\":\"env\",\"var\":\"MASK_SUGGEST_TEST\"}'::jsonb, \
                 '{\"max_connections\":2,\"acquire_timeout_secs\":5}'::jsonb)",
    )
    .bind(id)
    .bind(tenant)
    .bind(database)
    .execute(pool)
    .await
    .expect("insert datasource");
}

async fn sqlite_source(harness: &Harness, id: &str) -> String {
    let path = std::env::temp_dir()
        .join(format!("mask-suggest-{id}.sqlite"))
        .to_string_lossy()
        .into_owned();
    let _ = std::fs::remove_file(&path);

    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open sqlite fixture");
    sqlx::query(
        "CREATE TABLE users (\
           id INTEGER PRIMARY KEY, email TEXT, phone TEXT, password TEXT, \
           token_count INTEGER, full_name TEXT)",
    )
    .execute(&pool)
    .await
    .expect("create users");
    sqlx::query("CREATE TABLE orders (id INTEGER PRIMARY KEY, email TEXT)")
        .execute(&pool)
        .await
        .expect("create orders");
    pool.close().await;

    insert_source(harness.state.datasources.pool(), TEST_TENANT, id, &path).await;
    let mut spec = DataSourceSpec::new(
        id,
        TEST_TENANT,
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "MASK_SUGGEST_TEST".into(),
        },
    );
    spec.database = Some(path.clone());
    spec.pool = PoolConfig {
        max_connections: 2,
        acquire_timeout_secs: 5,
    };
    spec.readonly = true;
    harness
        .state
        .registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("register sqlite source");
    path
}

#[tokio::test]
async fn suggestions_are_read_only_and_aggregate_by_column_name() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!(
        "suggest-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlite_source(&harness, &id).await;

    // Existing local mask: suggestions must report it but never replace it.
    let masks_path = format!("/api/v1/datasources/{id}/column-masks");
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &masks_path,
        &admin,
        Some(json!({ "masks": [{ "column": "email", "strategy": "full" }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "seed mask: {envelope}");

    let path = format!("/api/v1/datasources/{id}/mask-suggestions");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &path,
        &admin,
        Some(json!({ "schemas": ["main"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "suggest: {envelope}");
    let items = envelope["data"]["items"].as_array().expect("items");
    let by_column = |column: &str| {
        items
            .iter()
            .find(|item| item["column"] == column)
            .unwrap_or_else(|| panic!("missing suggestion for {column}: {envelope}"))
    };

    assert_eq!(by_column("email")["suggested_strategy"], "partial");
    assert_eq!(by_column("email")["current_strategy"], "full");
    assert_eq!(
        by_column("email")["occurrences"].as_array().unwrap().len(),
        2
    );
    assert_eq!(by_column("phone")["suggested_strategy"], "partial");
    assert_eq!(by_column("password")["suggested_strategy"], "null");
    assert_eq!(by_column("full_name")["suggested_strategy"], "partial");
    assert!(
        items.iter().all(|item| item["column"] != "token_count"),
        "token_count must not match token: {envelope}"
    );
    assert!(
        items.iter().all(|item| item["column"] != "id"),
        "primary keys need an explicit comment: {envelope}"
    );

    // The read-only endpoint must not have written anything.
    let (status, envelope) = call(&harness.app, "GET", &masks_path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert_eq!(
        envelope["data"]["items"],
        json!([{ "column": "email", "strategy": "full" }]),
        "suggestions must not write masks: {envelope}"
    );
}

#[tokio::test]
async fn apply_merges_selected_columns_and_keeps_the_rest() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!(
        "suggest-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlite_source(&harness, &id).await;
    let masks_path = format!("/api/v1/datasources/{id}/column-masks");
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &masks_path,
        &admin,
        Some(json!({ "masks": [{ "column": "email", "strategy": "full" }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "seed mask: {envelope}");

    let apply_path = format!("/api/v1/datasources/{id}/mask-suggestions/apply");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &apply_path,
        &admin,
        Some(json!({
            "items": [
                { "column": "Password", "strategy": "null" },
                { "column": "phone", "strategy": "partial" }
            ]
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "apply: {envelope}");
    assert_eq!(
        envelope["data"]["items"],
        json!([
            { "column": "email", "strategy": "full" },
            { "column": "password", "strategy": "null" },
            { "column": "phone", "strategy": "partial" }
        ]),
        "selected columns merge; existing email stays: {envelope}"
    );

    let (status, envelope) = call(&harness.app, "GET", &masks_path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert_eq!(envelope["data"]["items"].as_array().unwrap().len(), 3);

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &apply_path,
        &admin,
        Some(json!({ "items": [{ "column": "phone", "strategy": "hash" }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "unknown strategy: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &apply_path,
        &admin,
        Some(json!({
            "items": [
                { "column": "phone", "strategy": "full" },
                { "column": "PHONE", "strategy": "null" }
            ]
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "duplicate column: {envelope}");

    let audited: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM admin_changes \
         WHERE action = 'datasource.mask_suggestions.apply' AND target = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .expect("count audit rows");
    assert_eq!(audited, 1, "one apply must be recorded");
}

#[tokio::test]
async fn empty_scope_cross_tenant_and_denied_grant_are_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!(
        "suggest-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlite_source(&harness, &id).await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/mask-suggestions"),
        &admin,
        Some(json!({ "tables": ["missing"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "empty scope: {envelope}");

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let other_tenant = format!("suggest-other-{suffix}");
    let foreign_id = format!("suggest-foreign-{suffix}");
    let identities = TenantRepo::new(pool.clone());
    let _ = identities
        .create(NewTenant::new(other_tenant.clone(), "Other"))
        .await;
    insert_source(&pool, &other_tenant, &foreign_id, "unused.sqlite").await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{foreign_id}/mask-suggestions"),
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross tenant: {envelope}");

    let denied_id = format!("suggest-denied-{suffix}");
    insert_source(&pool, TEST_TENANT, &denied_id, "unused.sqlite").await;
    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        Role::Admin,
        Grant::new(GrantKind::Datasource, &denied_id, false),
    );
    let grants = GrantStore::new();
    grants.replace(table);
    let denied = build_state(pool.clone(), grants);
    let denied_admin = token(&denied.auth, Role::Admin);
    let (status, envelope) = call(
        &denied.app,
        "POST",
        &format!("/api/v1/datasources/{denied_id}/mask-suggestions"),
        &denied_admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status.as_u16(), 403, "denied source: {envelope}");
}
