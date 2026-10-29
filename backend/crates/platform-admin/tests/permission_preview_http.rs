//! HTTP regression for E2 permission preview (interfaces §27).
//!
//! Real router + real PostgreSQL. Returns early when `TEST_DATABASE_URL` is unset.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_auth::hash_password;
use platform_core::{Grant, GrantKind, GrantStore, GrantTable, Role};
use platform_storage::{NewTenant, NewUser, TenantRepo, UserRepo};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, token, TEST_TENANT};

async fn get(app: &Router, path: &str, bearer: &str) -> (StatusCode, Value) {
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

async fn create_user(pool: &PgPool, tenant: &str, role: Role, prefix: &str) -> String {
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let id = format!("{prefix}-{suffix}");
    UserRepo::new(pool.clone())
        .create(NewUser::new(
            id.clone(),
            tenant,
            format!("{prefix}-{suffix}"),
            hash_password("preview-pw").expect("hash"),
            role,
        ))
        .await
        .expect("create user");
    id
}

fn operations(envelope: &Value) -> Vec<String> {
    envelope["data"]["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn permission_preview_reflects_role_matrix() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let viewer = create_user(&pool, TEST_TENANT, Role::Viewer, "e2-viewer").await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = get(
        &harness.app,
        &format!("/api/v1/users/{viewer}/permissions"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "preview: {envelope}");
    assert_eq!(envelope["data"]["role"], "viewer", "{envelope}");
    assert_eq!(envelope["data"]["user_id"], viewer.as_str(), "{envelope}");

    let ops = operations(&envelope);
    assert!(ops.contains(&"datasource:read".to_string()), "{ops:?}");
    assert!(ops.contains(&"tool:call".to_string()), "{ops:?}");
    assert!(!ops.contains(&"settings:manage".to_string()), "{ops:?}");
    assert!(!ops.contains(&"tenant:manage".to_string()), "{ops:?}");
    assert!(!ops.contains(&"user:manage".to_string()), "{ops:?}");
    assert!(envelope["data"]["tools"].is_array(), "{envelope}");
}

#[tokio::test]
async fn permission_preview_honours_role_grants() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let viewer = create_user(&pool, TEST_TENANT, Role::Viewer, "e2-grant").await;
    let grants = GrantStore::new();
    let harness = build_state(pool, grants.clone());
    let admin = token(&harness.auth, Role::Admin);

    // Empty table = the §11 fallback matrix.
    let (status, envelope) = get(
        &harness.app,
        &format!("/api/v1/users/{viewer}/permissions"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "preview: {envelope}");
    assert!(!operations(&envelope).contains(&"settings:manage".to_string()));

    // Explicit allow on the role must show up in the preview.
    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        Role::Viewer,
        Grant::new(GrantKind::Operation, "settings:manage", true),
    );
    grants.replace(table);

    let (status, envelope) = get(
        &harness.app,
        &format!("/api/v1/users/{viewer}/permissions"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "preview after grant: {envelope}");
    assert!(
        operations(&envelope).contains(&"settings:manage".to_string()),
        "{envelope}"
    );

    // Clearing the grants restores the matrix.
    grants.replace(GrantTable::new());
    let (_, envelope) = get(
        &harness.app,
        &format!("/api/v1/users/{viewer}/permissions"),
        &admin,
    )
    .await;
    assert!(!operations(&envelope).contains(&"settings:manage".to_string()));
}

#[tokio::test]
async fn permission_preview_is_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let other_tenant = format!("e2-other-{suffix}");
    let tenants = TenantRepo::new(pool.clone());
    let _ = tenants
        .create(NewTenant::new(other_tenant.clone(), "Other"))
        .await;
    let foreign = create_user(&pool, &other_tenant, Role::Admin, "e2-foreign").await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = get(
        &harness.app,
        &format!("/api/v1/users/{foreign}/permissions"),
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross-tenant: {envelope}");

    let (status, envelope) = get(
        &harness.app,
        "/api/v1/users/does-not-exist/permissions",
        &admin,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "unknown user: {envelope}");
}
