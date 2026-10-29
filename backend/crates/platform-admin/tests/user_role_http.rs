//! HTTP regression for A2 (`docs/interfaces.md` §21): the `users` / `roles`
//! endpoints moved off `settings:manage`, and two self-escalation paths are
//! closed.
//!
//! Driven through the real router (`tests/support`). Every case needs the
//! platform DB (`users` / `role_grants` are never resolved from memory), so the
//! file returns early when `TEST_DATABASE_URL` is unset — matching `tenant_api.rs`.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{Grant, GrantKind, GrantStore, GrantTable, Role};
use platform_storage::{NewTenant, NewUser, TenantRepo, UserRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, token, TEST_TENANT};

/// Issue any method with an optional JSON body and decode the `{code,data,message}`
/// envelope (same helper as `tenant_api.rs`).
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

/// A fresh store that grants exactly one `operation` to `role`.
fn grant_for(role: Role, target: &str) -> GrantStore {
    let store = GrantStore::new();
    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        role,
        Grant::new(GrantKind::Operation, target, true),
    );
    store.replace(table);
    store
}

/// Create the harness tenant and the `c1-user` account the forged token names,
/// so a missing guard would really change a stored role (not just 404).
async fn ensure_self(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        // Ignore a duplicate created by a concurrent case.
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
    let users = UserRepo::new(pool.clone());
    if users.get("c1-user").await.unwrap().is_none() {
        let _ = users
            .create(NewUser::new(
                "c1-user",
                TEST_TENANT,
                "c1-user",
                "argon2-hash",
                Role::Admin,
            ))
            .await;
    }
    // Idempotent across reruns: a previous reverse check may have demoted it.
    if let Some(user) = users.get("c1-user").await.unwrap() {
        if user.role != Role::Admin {
            let _ = users.update_role(TEST_TENANT, "c1-user", Role::Admin).await;
        }
    }
    // A second admin keeps the "last admin" rule from masking the self guard:
    // without the self check this demotion would succeed (200), not 409.
    if users.get("c1-other-admin").await.unwrap().is_none() {
        let _ = users
            .create(NewUser::new(
                "c1-other-admin",
                TEST_TENANT,
                "c1-other-admin",
                "argon2-hash",
                Role::Admin,
            ))
            .await;
    }
}

/// §21.1: `/api/v1/users*` now needs `user:manage`; a legacy `settings:manage`
/// grant must no longer unlock it.
#[tokio::test]
async fn users_endpoints_require_user_manage_not_settings_manage() {
    let Some(pool) = live_pool().await else {
        return;
    };

    // Baseline: the empty store gives admin the capability and operator none.
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let (status, _) = call(&harness.app, "GET", "/api/v1/users", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "admin keeps user:manage");

    let operator = token(&harness.auth, Role::Operator);
    let (status, _) = call(&harness.app, "GET", "/api/v1/users", Some(&operator), None).await;
    assert_eq!(
        status.as_u16(),
        403,
        "operator has no user:manage by default"
    );

    // The old permission no longer covers user management (§21.3 narrowing).
    let legacy = build_state(pool.clone(), grant_for(Role::Operator, "settings:manage"));
    let operator = token(&legacy.auth, Role::Operator);
    let (status, envelope) = call(&legacy.app, "GET", "/api/v1/users", Some(&operator), None).await;
    assert_eq!(
        status.as_u16(),
        403,
        "settings:manage must not unlock users any more: {envelope}"
    );

    // The new, narrower permission does unlock it.
    let scoped = build_state(pool.clone(), grant_for(Role::Operator, "user:manage"));
    let operator = token(&scoped.auth, Role::Operator);
    let (status, envelope) = call(&scoped.app, "GET", "/api/v1/users", Some(&operator), None).await;
    assert_eq!(
        status.as_u16(),
        200,
        "user:manage must unlock the list: {envelope}"
    );
}

/// §21.2 #1: an admin may not change their own role (self-escalation and
/// accidental self-demotion are both refused).
#[tokio::test]
async fn admin_cannot_change_their_own_role() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_self(&pool).await;

    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "PATCH",
        "/api/v1/users/c1-user/role",
        Some(&admin),
        Some(json!({ "role": "viewer" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "self role change: {envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .is_some_and(|m| m.contains("your own role")),
        "message should name the rule: {envelope}"
    );

    // The stored role is unchanged. Explicit page size: the shared test DB
    // accumulates users across binaries, and the default page is 20.
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/users?page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let me = envelope["data"]["items"]
        .as_array()
        .and_then(|items| items.iter().find(|u| u["id"] == "c1-user"))
        .expect("c1-user must still be listed");
    assert_eq!(me["role"], "admin", "role must not have changed");

    // A different user is not blocked by this rule (404 = not found, not 409).
    let (status, _) = call(
        &harness.app,
        "PATCH",
        "/api/v1/users/does-not-exist/role",
        Some(&admin),
        Some(json!({ "role": "viewer" })),
    )
    .await;
    assert_eq!(status.as_u16(), 404);
}

/// §21.2 #2: a caller with `role:manage` may not edit its **own** role grants
/// (that would let an operator grant itself `settings:manage` / `db:write`).
#[tokio::test]
async fn role_grants_cannot_be_self_edited() {
    let Some(pool) = live_pool().await else {
        return;
    };

    let scoped = build_state(pool.clone(), grant_for(Role::Operator, "role:manage"));
    let operator = token(&scoped.auth, Role::Operator);
    let (status, envelope) = call(
        &scoped.app,
        "PUT",
        "/api/v1/roles/operator/grants",
        Some(&operator),
        Some(json!({ "grants": [] })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "self grant edit: {envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .is_some_and(|m| m.contains("your own role")),
        "message should name the rule: {envelope}"
    );

    // An admin may still edit another role (here: clear operator overrides).
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        "/api/v1/roles/operator/grants",
        Some(&admin),
        Some(json!({ "grants": [] })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "admin edits another role: {envelope}");
}
