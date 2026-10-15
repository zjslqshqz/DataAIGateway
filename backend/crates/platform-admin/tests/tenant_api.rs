//! B4 — HTTP regression for the tenant-management endpoints
//! (`/api/v1/tenants*`, `docs/interfaces.md` §5.4).
//!
//! Drives the real router through `tests/support`. Every case needs the platform
//! DB (`tenants` is never resolved from memory), so the whole file returns early
//! when `TEST_DATABASE_URL` / `DATABASE_URL` is unset — matching `audit_sink.rs`.
//!
//! Covers: the empty-tenant CRUD round trip, duplicate/invalid `id` → 400/409,
//! deleting the `default` tenant or an occupied tenant → 409, a non-default
//! tenant's admin → 403 (the platform-operator guard, §5.4), and a viewer
//! (no `settings:manage`) → 403.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::NewUser;
use serde_json::{json, Value};
use tower::ServiceExt;

use support::{build_state, live_pool, token};

/// Issue any method with an optional JSON body and decode the standard
/// `{ code, data, message }` envelope (the harness only ships a POST helper).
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

/// A fresh, URL-safe tenant id unique to this run, so reruns never collide.
fn fresh_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    )
}

#[tokio::test]
async fn tenant_crud_roundtrip() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = fresh_id("acme");

    // Create.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "Acme Corp" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create envelope: {envelope}");
    assert_eq!(envelope["data"]["id"], id);
    assert_eq!(envelope["data"]["name"], "Acme Corp");

    // List is paginated and well-formed. Rows are ordered oldest-first, so the
    // just-created tenant sits on the last page — assert the envelope shape and
    // count here, and rely on the `GET {id}` below to prove the row is readable.
    let (status, envelope) = call(&harness.app, "GET", "/api/v1/tenants", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "list envelope: {envelope}");
    assert!(
        envelope["data"]["total"].as_u64().unwrap_or(0) >= 1,
        "list should count at least the new tenant: {envelope}"
    );
    assert!(
        envelope["data"]["items"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "list should return a non-empty page: {envelope}"
    );

    // Read one.
    let path = format!("/api/v1/tenants/{id}");
    let (status, envelope) = call(&harness.app, "GET", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(envelope["data"]["name"], "Acme Corp");

    // Rename.
    let (status, envelope) = call(
        &harness.app,
        "PATCH",
        &path,
        Some(&admin),
        Some(json!({ "name": "Acme Renamed" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "patch envelope: {envelope}");
    assert_eq!(envelope["data"]["name"], "Acme Renamed");

    // Duplicate id is a 409.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "Again" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "duplicate envelope: {envelope}");

    // An id outside [A-Za-z0-9_-] is a 400.
    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": "bad id/with slash", "name": "Nope" })),
    )
    .await;
    assert_eq!(status.as_u16(), 400);

    // Empty tenant deletes cleanly, then reads back as 404.
    let (status, envelope) = call(&harness.app, "DELETE", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "delete envelope: {envelope}");
    let (status, _) = call(&harness.app, "GET", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 404);
}

#[tokio::test]
async fn default_tenant_cannot_be_deleted() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "DELETE",
        "/api/v1/tenants/default",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 409, "envelope: {envelope}");
    assert_eq!(envelope["code"], 409);
}

#[tokio::test]
async fn occupied_tenant_cannot_be_deleted() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = fresh_id("busy");
    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "Busy" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    // Attach a user so the tenant is no longer empty.
    harness
        .state
        .users
        .create(NewUser::new(
            uuid::Uuid::new_v4().to_string(),
            id.clone(),
            "u1",
            "$argon2id$placeholder",
            Role::Viewer,
        ))
        .await
        .expect("seed a user");

    let path = format!("/api/v1/tenants/{id}");
    let (status, envelope) = call(&harness.app, "DELETE", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 409, "envelope: {envelope}");

    // Clean up: drop the user, then the now-empty tenant.
    sqlx::query("DELETE FROM users WHERE tenant_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .expect("cleanup users");
    let (status, _) = call(&harness.app, "DELETE", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
}

#[tokio::test]
async fn admin_of_another_tenant_is_403() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool, GrantStore::new());
    // A valid admin token for a tenant other than the platform default. The
    // platform-operator guard rejects it with 403 (§5.4). This branch is
    // theoretical today (`auth/login` only resolves users from the default
    // tenant) but is exactly what a future multi-tenant login must hit.
    let outsider = harness
        .auth
        .issue_token("outsider", "another-tenant", Role::Admin, Vec::new())
        .expect("token should sign");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/tenants",
        Some(&outsider),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
}

#[tokio::test]
async fn non_admin_is_403() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool, GrantStore::new());
    // Viewer lacks `settings:manage` (§11) — the rule that actually guards §5.4.
    let viewer = token(&harness.auth, Role::Viewer);

    let (status, envelope) =
        call(&harness.app, "GET", "/api/v1/tenants", Some(&viewer), None).await;
    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
}
