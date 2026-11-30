//! HTTP regression for §54 data-source documentation.
//!
//! Real router + real PostgreSQL metadata DB + a local SQLite source. Returns
//! early when `TEST_DATABASE_URL` is unset, matching the other admin suites.

mod support;

use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{DatabaseType, Grant, GrantKind, GrantStore, GrantTable, Role};
use platform_datasource::{CredentialRef, DataSourceSpec, EnvResolver, PoolConfig};
use platform_storage::{NewDocRevision, NewTenant, TenantRepo};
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
                 '{\"type\":\"env\",\"var\":\"DOC_TEST\"}'::jsonb, \
                 '{\"max_connections\":2,\"acquire_timeout_secs\":5}'::jsonb)",
    )
    .bind(id)
    .bind(tenant)
    .bind(database)
    .execute(pool)
    .await
    .expect("insert datasource");
}

/// Create a SQLite source with `users` and `orders`, insert its metadata row,
/// and register its live pool in the harness registry.
async fn sqlite_source(harness: &Harness, id: &str) -> String {
    let path = std::env::temp_dir()
        .join(format!("datasource-docs-{id}.sqlite"))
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
    sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, phone TEXT)")
        .execute(&pool)
        .await
        .expect("create users");
    sqlx::query("CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, total INTEGER)")
        .execute(&pool)
        .await
        .expect("create orders");
    pool.close().await;

    insert_source(
        &harness.state.datasources.pool().clone(),
        TEST_TENANT,
        id,
        &path,
    )
    .await;

    let mut spec = DataSourceSpec::new(
        id,
        TEST_TENANT,
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "DOC_TEST".into(),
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

async fn wait_for_revision(app: &Router, bearer: &str, base: &str) -> Value {
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (status, envelope) = call(app, "GET", base, bearer, None).await;
        assert_eq!(status.as_u16(), 200, "revision: {envelope}");
        let status = envelope["data"]["status"].as_str().unwrap_or("");
        if status != "generating" {
            return envelope["data"].clone();
        }
    }
    panic!("revision did not finish generating");
}

#[tokio::test]
async fn deterministic_docs_generate_edit_publish_and_archive() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("docs-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;
    let base = format!("/api/v1/datasources/{id}/docs");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "schemas": ["main"], "tables": ["users"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "generate: {envelope}");
    let revision_id = envelope["data"]["revision_id"]
        .as_str()
        .expect("revision id")
        .to_string();
    assert_eq!(envelope["data"]["status"], "generating", "{envelope}");

    let revision_path = format!("{base}/revisions/{revision_id}");
    let revision = wait_for_revision(&harness.app, &admin, &revision_path).await;
    assert_eq!(revision["status"], "draft", "{revision}");
    assert_eq!(revision["generator"], "deterministic", "{revision}");
    assert_eq!(revision["table_count"], 1, "{revision}");
    assert_eq!(revision["tables"][0]["schema"], "main", "{revision}");
    assert_eq!(revision["tables"][0]["table"], "users", "{revision}");

    let table_path = format!("{revision_path}/tables/main/users");
    let (status, envelope) = call(&harness.app, "GET", &table_path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "table: {envelope}");
    let content = envelope["data"]["content_md"].as_str().expect("content");
    assert!(content.contains("email"), "{content}");
    assert!(content.contains("phone"), "{content}");

    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &table_path,
        &admin,
        Some(json!({ "content_md": "# users\n\nEdited by the reviewer." })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "edit: {envelope}");
    assert_eq!(
        envelope["data"]["content_md"],
        "# users\n\nEdited by the reviewer."
    );

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{revision_path}/publish"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "publish: {envelope}");
    assert_eq!(envelope["data"]["status"], "published", "{envelope}");

    let (status, envelope) = call(&harness.app, "GET", &base, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "index: {envelope}");
    assert_eq!(envelope["data"]["published"]["revision_id"], revision_id);
    assert_eq!(envelope["data"]["latest"]["revision_id"], revision_id);
    assert_eq!(envelope["data"]["stale"], false, "{envelope}");

    // Published revisions are immutable and cannot be archived directly.
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &table_path,
        &admin,
        Some(json!({ "content_md": "late edit" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "edit published: {envelope}");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{revision_path}/archive"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 409, "archive published: {envelope}");

    // A second generation + publish archives the first revision.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "schemas": ["main"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "second generate: {envelope}");
    let second_id = envelope["data"]["revision_id"]
        .as_str()
        .expect("second revision id")
        .to_string();
    let second_path = format!("{base}/revisions/{second_id}");
    let second = wait_for_revision(&harness.app, &admin, &second_path).await;
    assert_eq!(second["status"], "draft", "{second}");
    assert_eq!(second["table_count"], 2, "{second}");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{second_path}/publish"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "second publish: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &revision_path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "old revision: {envelope}");
    assert_eq!(envelope["data"]["status"], "archived", "{envelope}");

    let (status, envelope) = call(&harness.app, "GET", &base, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "index after re-publish: {envelope}");
    assert_eq!(envelope["data"]["published"]["revision_id"], second_id);
    assert_eq!(envelope["data"]["stale"], false, "{envelope}");
}

#[tokio::test]
async fn empty_scope_and_missing_pool_are_rejected_before_a_revision_exists() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("docs-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;
    let base = format!("/api/v1/datasources/{id}/docs");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "tables": ["missing"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "empty scope: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &base, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert_eq!(envelope["data"]["latest"], Value::Null, "{envelope}");

    let no_pool_id = format!(
        "docs-nopool-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let path = std::env::temp_dir()
        .join(format!("{no_pool_id}.sqlite"))
        .to_string_lossy()
        .into_owned();
    insert_source(&pool, TEST_TENANT, &no_pool_id, &path).await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{no_pool_id}/docs/generate"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 500, "missing pool: {envelope}");
}

#[tokio::test]
async fn concurrent_generation_is_409_and_documents_are_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("docs-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;
    harness
        .state
        .datasource_docs()
        .create_generating(&NewDocRevision {
            id: format!("held-{id}"),
            tenant_id: TEST_TENANT.into(),
            datasource_id: id.clone(),
            source_fingerprint: "pending".into(),
            created_by: None,
        })
        .await
        .expect("seed generating revision");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/docs/generate"),
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "concurrent generate: {envelope}");

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let other_tenant = format!("docs-other-{suffix}");
    let foreign_id = format!("docs-foreign-{suffix}");
    let identities = TenantRepo::new(pool.clone());
    let _ = identities
        .create(NewTenant::new(other_tenant.clone(), "Other"))
        .await;
    insert_source(&pool, &other_tenant, &foreign_id, "unused.sqlite").await;
    let (status, envelope) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/datasources/{foreign_id}/docs"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross tenant: {envelope}");
}

#[tokio::test]
async fn explicit_datasource_deny_is_403() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;

    let id = format!("docs-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    insert_source(&pool, TEST_TENANT, &id, "unused.sqlite").await;

    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        Role::Admin,
        Grant::new(GrantKind::Datasource, &id, false),
    );
    let grants = GrantStore::new();
    grants.replace(table);
    let harness = build_state(pool.clone(), grants);
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/datasources/{id}/docs"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "denied source: {envelope}");
}

#[tokio::test]
async fn check_detects_schema_drift_after_publish() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("docs-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let path = sqlite_source(&harness, &id).await;
    let base = format!("/api/v1/datasources/{id}/docs");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "{envelope}");
    let revision_id = envelope["data"]["revision_id"]
        .as_str()
        .expect("revision id")
        .to_string();
    let revision_path = format!("{base}/revisions/{revision_id}");
    wait_for_revision(&harness.app, &admin, &revision_path).await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{revision_path}/publish"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");

    let (status, envelope) =
        call(&harness.app, "POST", &format!("{base}/check"), &admin, None).await;
    assert_eq!(status.as_u16(), 200, "fresh check: {envelope}");
    assert_eq!(envelope["data"]["stale"], false, "{envelope}");

    let sqlite = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&path))
        .await
        .expect("open sqlite fixture");
    sqlx::query("ALTER TABLE users ADD COLUMN nickname TEXT")
        .execute(&sqlite)
        .await
        .expect("alter users");
    sqlite.close().await;

    let (status, envelope) =
        call(&harness.app, "POST", &format!("{base}/check"), &admin, None).await;
    assert_eq!(status.as_u16(), 200, "drift check: {envelope}");
    assert_eq!(envelope["data"]["stale"], true, "{envelope}");
}

#[tokio::test]
async fn mcp_resources_expose_only_published_docs() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!(
        "docs-mcp-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlite_source(&harness, &id).await;
    let base = format!("/api/v1/datasources/{id}/docs");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "{envelope}");
    let revision_id = envelope["data"]["revision_id"]
        .as_str()
        .expect("revision id")
        .to_string();
    let revision_path = format!("{base}/revisions/{revision_id}");
    wait_for_revision(&harness.app, &admin, &revision_path).await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{revision_path}/publish"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "publish: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/mcp/resources", &admin, None).await;
    assert_eq!(status.as_u16(), 200, "resources: {envelope}");
    let items = envelope["data"]["items"].as_array().expect("items");
    assert!(
        items
            .iter()
            .any(|item| item["uri"] == format!("db://{id}/docs")),
        "docs resource must be listed: {envelope}"
    );
    let templates = envelope["data"]["templates"].as_array().expect("templates");
    assert!(
        templates
            .iter()
            .any(|item| item["uri"] == format!("db://{id}/table/{{schema}}/{{table}}/doc")),
        "table doc template must be listed: {envelope}"
    );

    let docs_uri = format!("db://{id}/docs");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/resources/read",
        &admin,
        Some(json!({ "uri": docs_uri })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "read docs: {envelope}");
    let index: Value =
        serde_json::from_str(envelope["data"]["text"].as_str().expect("text")).expect("index json");
    assert_eq!(index["revision_id"], revision_id, "{index}");
    assert_eq!(index["stale"], false, "{index}");
    let table_uri = index["tables"]
        .as_array()
        .and_then(|tables| tables.iter().find(|table| table["table"] == "users"))
        .and_then(|table| table["uri"].as_str())
        .expect("users doc uri")
        .to_string();
    assert_eq!(table_uri, format!("db://{id}/table/main/users/doc"));

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/resources/read",
        &admin,
        Some(json!({ "uri": table_uri })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "read table doc: {envelope}");
    assert_eq!(envelope["data"]["mime_type"], "text/markdown", "{envelope}");
    assert!(
        envelope["data"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("email")),
        "{envelope}"
    );

    // A newer draft must not change what MCP sees.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "tables": ["orders"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "draft generate: {envelope}");
    let draft_id = envelope["data"]["revision_id"]
        .as_str()
        .expect("draft revision id")
        .to_string();
    wait_for_revision(
        &harness.app,
        &admin,
        &format!("{base}/revisions/{draft_id}"),
    )
    .await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/resources/read",
        &admin,
        Some(json!({ "uri": docs_uri })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "read docs after draft: {envelope}");
    let index: Value =
        serde_json::from_str(envelope["data"]["text"].as_str().expect("text")).expect("index json");
    assert_eq!(
        index["revision_id"], revision_id,
        "draft must stay hidden: {index}"
    );

    // A source without a published revision is a 404, not an empty document.
    let no_docs_id = format!(
        "docs-empty-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    sqlite_source(&harness, &no_docs_id).await;
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/resources/read",
        &admin,
        Some(json!({ "uri": format!("db://{no_docs_id}/docs") })),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "no published docs: {envelope}");
}
