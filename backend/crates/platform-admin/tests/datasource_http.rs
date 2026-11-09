//! HTTP regression for §40: creating a data source with an id owned by another
//! tenant must return 409 and must never move the row between tenants.
//!
//! Real router + real PostgreSQL; returns early when `TEST_DATABASE_URL` is unset.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::{DataSourceRepo, NewTenant, TenantRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, TEST_TENANT};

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

async fn insert_source(pool: &PgPool, tenant: &str, id: &str) {
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, $1, 'sqlite', '{\"type\":\"env\",\"var\":\"B40_PW\"}', '{}')",
    )
    .bind(id)
    .bind(tenant)
    .execute(pool)
    .await
    .expect("insert datasource");
}

/// §40: another tenant's id is a conflict (409), not a permission error, and
/// the existing row must stay with its owner.
#[tokio::test]
async fn cross_tenant_datasource_id_is_409_without_takeover() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let tenants = TenantRepo::new(pool.clone());

    let other = tenants
        .create(NewTenant::new(
            format!("b40-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            "other",
        ))
        .await
        .expect("create other tenant");
    let id = format!("b40-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    insert_source(&pool, TEST_TENANT, &id).await;

    let other_admin = harness
        .auth
        .issue_token("b40-user", &other.id, Role::Admin, Vec::new())
        .expect("issue token for other tenant");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &other_admin,
        Some(json!({
            "id": id,
            "name": "takeover",
            "db_type": "sqlite",
            "database": "/tmp/b40-other.sqlite",
            "credential_ref": { "type": "env", "var": "B40_PW" },
            "readonly": true
        })),
    )
    .await;

    assert_eq!(status.as_u16(), 409, "create: {envelope}");
    assert_eq!(envelope["code"], 409, "{envelope}");
    assert_eq!(
        envelope["message"], "datasource id is already in use",
        "{envelope}"
    );

    let owner: String = sqlx::query_scalar("SELECT tenant_id FROM datasources WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .expect("owner row");
    assert_eq!(owner, TEST_TENANT, "row must not move to the caller");

    let moved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM datasources WHERE id = $1 AND tenant_id = $2",
    )
    .bind(&id)
    .bind(&other.id)
    .fetch_one(&pool)
    .await
    .expect("count in other tenant");
    assert_eq!(moved, 0, "caller must not own the existing id");

    DataSourceRepo::new(pool.clone())
        .delete_cascade(TEST_TENANT, &id)
        .await
        .expect("cleanup source");
    tenants
        .delete_cascade(&other.id)
        .await
        .expect("cleanup tenant");
}
