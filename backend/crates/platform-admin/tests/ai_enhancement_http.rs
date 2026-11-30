//! §56 AI enhancement over a local mock provider (no external calls).

mod support;

use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use axum::{routing::post, Json, Router};
use platform_core::{DatabaseType, GrantStore, Role};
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
                 '{\"type\":\"env\",\"var\":\"AI_TEST\"}'::jsonb, \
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
        .join(format!("ai-enhance-{id}.sqlite"))
        .to_string_lossy()
        .into_owned();
    let _ = std::fs::remove_file(&path);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true),
        )
        .await
        .expect("open sqlite fixture");
    sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT, nickname TEXT)")
        .execute(&pool)
        .await
        .expect("create users");
    sqlx::query("CREATE TABLE fail_ai (id INTEGER PRIMARY KEY, email TEXT)")
        .execute(&pool)
        .await
        .expect("create fail_ai");
    pool.close().await;

    insert_source(harness.state.datasources.pool(), TEST_TENANT, id, &path).await;
    let mut spec = DataSourceSpec::new(
        id,
        TEST_TENANT,
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "AI_TEST".into(),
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

async fn mock_ai() -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let prompt = body.to_string();
            if prompt.contains("fail_ai") {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error":"boom"})),
                );
            }
            let content = if prompt.contains("data-security") {
                r#"[{"column":"nickname","strategy":"partial","confidence":"medium","reason":"nickname is personal"}]"#.to_string()
            } else {
                r#"[{"schema":"main","table":"users","summary":"用户表","notes":"邮箱用于登录。"}]"#.to_string()
            };
            (
                StatusCode::OK,
                Json(json!({"choices":[{"message":{"content":content}}]})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/v1")
}

async fn wait_revision(app: &Router, bearer: &str, base: &str) -> Value {
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (status, envelope) = call(app, "GET", base, bearer, None).await;
        assert_eq!(status.as_u16(), 200, "{envelope}");
        if envelope["data"]["status"] != "generating" {
            return envelope["data"].clone();
        }
    }
    panic!("revision did not finish");
}

#[tokio::test]
async fn ai_enriches_docs_but_degrades_to_draft_on_failure() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let base_url = mock_ai().await;
    std::env::set_var("PLATFORM_AI_ENABLED", "1");
    std::env::set_var("PLATFORM_AI_BASE_URL", &base_url);
    std::env::set_var("PLATFORM_AI_MODEL", "mock-model");
    std::env::set_var("PLATFORM_AI_API_KEY", "mock-key");
    std::env::set_var("PLATFORM_AI_TIMEOUT_SECS", "5");

    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let id = format!("ai-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;

    let base = format!("/api/v1/datasources/{id}/docs");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "tables": ["users"], "use_ai": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "{envelope}");
    let revision_id = envelope["data"]["revision_id"]
        .as_str()
        .unwrap()
        .to_string();
    let revision_path = format!("{base}/revisions/{revision_id}");
    let revision = wait_revision(&harness.app, &admin, &revision_path).await;
    assert_eq!(revision["generator"], "ai", "{revision}");
    assert_eq!(revision["model"], "mock-model", "{revision}");
    assert_eq!(revision["prompt_version"], "docs-v1", "{revision}");
    assert_eq!(revision["error"], Value::Null, "{revision}");

    let table_path = format!("{revision_path}/tables/main/users");
    let (status, envelope) = call(&harness.app, "GET", &table_path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert!(
        envelope["data"]["content_md"]
            .as_str()
            .is_some_and(|text| text.contains("AI notes") && text.contains("邮箱用于登录")),
        "{envelope}"
    );

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("{base}/generate"),
        &admin,
        Some(json!({ "tables": ["fail_ai"], "use_ai": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 202, "{envelope}");
    let failed_id = envelope["data"]["revision_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = wait_revision(
        &harness.app,
        &admin,
        &format!("{base}/revisions/{failed_id}"),
    )
    .await;
    assert_eq!(
        failed["status"], "draft",
        "AI failure must still draft: {failed}"
    );
    assert_eq!(failed["generator"], "deterministic", "{failed}");
    assert_eq!(failed["error"], "ai_http_error", "{failed}");

    std::env::remove_var("PLATFORM_AI_ENABLED");
    std::env::remove_var("PLATFORM_AI_BASE_URL");
    std::env::remove_var("PLATFORM_AI_MODEL");
    std::env::remove_var("PLATFORM_AI_API_KEY");
    std::env::remove_var("PLATFORM_AI_TIMEOUT_SECS");
}

#[tokio::test]
async fn ai_mask_suggestions_only_add_new_columns_and_never_write_masks() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let base_url = mock_ai().await;
    std::env::set_var("PLATFORM_AI_ENABLED", "1");
    std::env::set_var("PLATFORM_AI_BASE_URL", &base_url);
    std::env::set_var("PLATFORM_AI_MODEL", "mock-model");
    std::env::set_var("PLATFORM_AI_API_KEY", "mock-key");
    std::env::set_var("PLATFORM_AI_TIMEOUT_SECS", "5");

    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let id = format!("ai-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/mask-suggestions"),
        &admin,
        Some(json!({ "tables": ["users"], "use_ai": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let items = envelope["data"]["items"].as_array().expect("items");
    let nickname = items
        .iter()
        .find(|item| item["column"] == "nickname")
        .expect("AI nickname suggestion");
    assert_eq!(nickname["source"], "ai", "{envelope}");
    assert_eq!(nickname["confidence"], "medium", "{envelope}");
    assert_eq!(nickname["suggested_strategy"], "partial", "{envelope}");
    assert_eq!(envelope["data"]["ai_error"], Value::Null, "{envelope}");
    let email = items
        .iter()
        .find(|item| item["column"] == "email")
        .expect("rule email suggestion");
    assert_eq!(email["source"], "rule", "{envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/datasources/{id}/column-masks"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    assert_eq!(
        envelope["data"]["items"],
        json!([]),
        "AI suggestions must not write masks: {envelope}"
    );

    std::env::remove_var("PLATFORM_AI_ENABLED");
    std::env::remove_var("PLATFORM_AI_BASE_URL");
    std::env::remove_var("PLATFORM_AI_MODEL");
    std::env::remove_var("PLATFORM_AI_API_KEY");
    std::env::remove_var("PLATFORM_AI_TIMEOUT_SECS");
}

#[tokio::test]
async fn unconfigured_ai_is_409_for_both_entry_points() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    for key in [
        "PLATFORM_AI_ENABLED",
        "PLATFORM_AI_BASE_URL",
        "PLATFORM_AI_MODEL",
        "PLATFORM_AI_API_KEY",
    ] {
        std::env::remove_var(key);
    }
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let id = format!("ai-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    sqlite_source(&harness, &id).await;

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/docs/generate"),
        &admin,
        Some(json!({ "use_ai": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "docs use_ai: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/mask-suggestions"),
        &admin,
        Some(json!({ "use_ai": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "mask suggestions use_ai: {envelope}");
}
