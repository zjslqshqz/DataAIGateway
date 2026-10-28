//! HTTP regression for A1 (`docs/interfaces.md` §22): permission-changing admin
//! writes are recorded and the reversible ones can be rolled back.
//!
//! Real router + real PostgreSQL (`tests/support`); returns early when
//! `TEST_DATABASE_URL` is unset, matching `tenant_api.rs`.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, NewUser, TenantRepo, UserRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, token, TEST_TENANT};

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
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
    let envelope = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, envelope)
}

/// Ensure the harness tenant exists (`role_grants` / `users` reference it).
async fn ensure_tenant(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
}

/// Create (or reset) a user and return its id.
async fn ensure_user(pool: &PgPool, username: &str, role: Role) -> String {
    let users = UserRepo::new(pool.clone());
    let unique = format!(
        "{username}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let id = unique.clone();
    users
        .create(NewUser::new(&id, TEST_TENANT, &unique, "argon2-hash", role))
        .await
        .expect("create user");
    id
}

/// Newest matching change in the list envelope.
fn find_change(envelope: &Value, action: &str, target: &str) -> Option<Value> {
    envelope["data"]["items"]
        .as_array()?
        .iter()
        .find(|item| item["action"] == action && item["target"] == target)
        .cloned()
}

#[tokio::test]
async fn role_change_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let target_id = ensure_user(&pool, "a1-role-target", Role::Viewer).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let path = format!("/api/v1/users/{target_id}/role");
    let (status, envelope) = call(
        &harness.app,
        "PATCH",
        &path,
        Some(&admin),
        Some(json!({ "role": "operator" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "role change: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=user.role&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "user.role", &target_id)
        .unwrap_or_else(|| panic!("no user.role change for {target_id}: {envelope}"));
    assert_eq!(change["before"]["role"], "viewer", "{change}");
    assert_eq!(change["after"]["role"], "operator", "{change}");
    assert_eq!(change["reversible"], true, "{change}");
    let change_id = change["id"].as_i64().expect("change id");

    let rollback = format!("/api/v1/admin-changes/{change_id}/rollback");
    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/users", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    let user = envelope["data"]["items"]
        .as_array()
        .and_then(|items| items.iter().find(|u| u["id"] == target_id.as_str()))
        .expect("target still listed");
    assert_eq!(
        user["role"], "viewer",
        "rollback restored the previous role"
    );

    // The row is consumed: a second rollback is a 409, not a silent re-apply.
    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 409, "second rollback: {envelope}");
}

#[tokio::test]
async fn role_grants_change_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    // Start from a known empty state, then add one grant.
    let path = "/api/v1/roles/viewer/grants";
    let (status, _) = call(
        &harness.app,
        "PUT",
        path,
        Some(&admin),
        Some(json!({ "grants": [] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let grant = json!({ "kind": "operation", "target": "audit:read", "allow": true });
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        path,
        Some(&admin),
        Some(json!({ "grants": [grant] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "put grants: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=role_grants.replace&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "role_grants.replace", "viewer")
        .unwrap_or_else(|| panic!("no role_grants change: {envelope}"));
    assert_eq!(change["after"], json!([grant]), "{change}");
    let change_id = change["id"].as_i64().expect("change id");

    let rollback = format!("/api/v1/admin-changes/{change_id}/rollback");
    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["grants"],
        json!([]),
        "rollback restored the empty grant set"
    );
}

#[tokio::test]
async fn rollback_requires_the_matching_permission() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let target_id = ensure_user(&pool, "a1-perm-target", Role::Viewer).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, _) = call(
        &harness.app,
        "PATCH",
        &format!("/api/v1/users/{target_id}/role"),
        Some(&admin),
        Some(json!({ "role": "operator" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=user.role&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change_id = find_change(&envelope, "user.role", &target_id)
        .and_then(|change| change["id"].as_i64())
        .expect("change id");

    // Operator can *read* the log (audit:read) but cannot roll the change back.
    let operator = token(&harness.auth, Role::Operator);
    let (status, _) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes",
        Some(&operator),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "operator may read the change log");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{change_id}/rollback"),
        Some(&operator),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "operator rollback: {envelope}");
}

#[tokio::test]
async fn non_reversible_change_cannot_be_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let username = format!("a1-new-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/users",
        Some(&admin),
        Some(json!({ "username": username, "password": "pw", "role": "viewer" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create user: {envelope}");
    let user_id = envelope["data"]["id"]
        .as_str()
        .expect("user id")
        .to_string();

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=user.create&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change_id = find_change(&envelope, "user.create", &user_id)
        .and_then(|change| change["id"].as_i64())
        .unwrap_or_else(|| panic!("no user.create change: {envelope}"));

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{change_id}/rollback"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 400, "create is not reversible: {envelope}");
}

#[tokio::test]
async fn settings_change_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    // Baseline 50, then change to 60.
    let (status, _) = call(
        &harness.app,
        "PUT",
        "/api/v1/settings",
        Some(&admin),
        Some(json!({ "settings": { "rate_limit.global_qps": 50 } })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        "/api/v1/settings",
        Some(&admin),
        Some(json!({ "settings": { "rate_limit.global_qps": 60 } })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "put settings: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=settings.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "settings.update", "settings")
        .unwrap_or_else(|| panic!("no settings.update change: {envelope}"));
    assert_eq!(change["before"]["rate_limit.global_qps"], 50, "{change}");
    assert_eq!(change["after"]["rate_limit.global_qps"], 60, "{change}");
    let change_id = change["id"].as_i64().expect("change id");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{change_id}/rollback"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) =
        call(&harness.app, "GET", "/api/v1/settings", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["rate_limit.global_qps"],
        json!(50),
        "rollback restored the previous value"
    );
}
