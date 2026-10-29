//! HTTP regression for B4 column masks (interfaces §25).
//!
//! Real router + real PostgreSQL. Returns early when `TEST_DATABASE_URL` is unset.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, TenantRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, token, TEST_TENANT};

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

/// Insert a minimal data-source row; masking only needs the id + tenant.
async fn insert_source(pool: &PgPool, tenant: &str, id: &str) {
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \n         VALUES ($1, $2, $1, 'sqlite', '{\"type\":\"env\",\"var\":\"B4_PW\"}', '{}')",
    )
    .bind(id)
    .bind(tenant)
    .execute(pool)
    .await
    .expect("insert datasource");
}

#[tokio::test]
async fn column_mask_api_replaces_and_lists() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("b4-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    insert_source(&pool, TEST_TENANT, &id).await;
    let path = format!("/api/v1/datasources/{id}/column-masks");

    let (status, envelope) = call(&harness.app, "GET", &path, &admin, None).await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    assert_eq!(envelope["data"]["items"], json!([]), "{envelope}");

    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        &admin,
        Some(json!({
            "masks": [
                { "column": "Phone", "strategy": "partial" },
                { "column": "Email", "strategy": "full" }
            ]
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "put: {envelope}");
    assert_eq!(
        envelope["data"]["items"],
        json!([
            { "column": "email", "strategy": "full" },
            { "column": "phone", "strategy": "partial" }
        ]),
        "stored lowercase and sorted: {envelope}"
    );

    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        &admin,
        Some(json!({ "masks": [] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "clear: {envelope}");
    assert_eq!(envelope["data"]["items"], json!([]), "{envelope}");
}

#[tokio::test]
async fn column_mask_api_is_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let other_tenant = format!("b4-other-{suffix}");
    let id = format!("b4-foreign-{suffix}");
    let identities = TenantRepo::new(pool.clone());
    let _ = identities
        .create(NewTenant::new(other_tenant.clone(), "Other"))
        .await;
    insert_source(&pool, &other_tenant, &id).await;
    let path = format!("/api/v1/datasources/{id}/column-masks");

    let (status, envelope) = call(&harness.app, "GET", &path, &admin, None).await;
    assert_eq!(status.as_u16(), 404, "cross-tenant list: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        &admin,
        Some(json!({ "masks": [{ "column": "email", "strategy": "full" }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross-tenant write: {envelope}");
}

#[tokio::test]
async fn column_mask_rejects_unknown_strategy() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("b4-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    insert_source(&pool, TEST_TENANT, &id).await;
    let path = format!("/api/v1/datasources/{id}/column-masks");

    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        &admin,
        Some(json!({ "masks": [{ "column": "email", "strategy": "hash" }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "unknown strategy: {envelope}");

    // Case-insensitive duplicates are rejected instead of silently merged.
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        &admin,
        Some(json!({
            "masks": [
                { "column": "email", "strategy": "full" },
                { "column": "EMAIL", "strategy": "null" }
            ]
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "duplicate column: {envelope}");
}
