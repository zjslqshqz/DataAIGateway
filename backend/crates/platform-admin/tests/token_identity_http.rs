//! §23: token revocation and role changes take effect on the next request.
//!
//! Real router + real PostgreSQL, with the production identity resolver
//! (`DbIdentity`) wired in. Returns early when `TEST_DATABASE_URL` is unset.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::Router;
use platform_auth::hash_password;
use platform_core::{GrantStore, Role};
use platform_gateway::DbIdentity;
use platform_storage::{NewTenant, NewUser, TenantRepo, UserRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, TEST_TENANT};

const PASSWORD: &str = "s3cret-pw";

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

async fn ensure_tenant(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
}

/// Create a user with a known password and return its id.
async fn create_user(pool: &PgPool, role: Role, prefix: &str) -> String {
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let id = format!("{prefix}-{suffix}");
    let username = format!("{prefix}-{suffix}");
    UserRepo::new(pool.clone())
        .create(NewUser::new(
            id.clone(),
            TEST_TENANT,
            username,
            hash_password(PASSWORD).expect("hash"),
            role,
        ))
        .await
        .expect("create user");
    id
}

fn username_of(id: &str) -> &str {
    id
}

/// The production wiring: every protected request re-resolves the account.
fn db_harness(pool: PgPool) -> support::Harness {
    let identity = Arc::new(DbIdentity::new(UserRepo::new(pool.clone())));
    support::build_state_with_identity(pool, GrantStore::new(), identity)
}

async fn login(app: &Router, username: &str) -> String {
    // The real server is served with connect-info; the handler reads the peer
    // address for the §4.1 login rate limiter, so the test must provide it.
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45454))))
        .body(Body::from(
            json!({ "username": username, "password": PASSWORD }).to_string(),
        ))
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
    let envelope: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status.as_u16(), 200, "login: {envelope}");
    envelope["data"]["token"]
        .as_str()
        .expect("token")
        .to_string()
}

#[tokio::test]
async fn demoted_admin_loses_privileges_immediately() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    // Keep a second admin around: demoting the tenant last admin is a 409 by
    // design, and on a fresh database the target would otherwise be the only one.
    let _anchor = create_user(&pool, Role::Admin, "a3-anchor").await;
    let id = create_user(&pool, Role::Admin, "a3-demote").await;
    let harness = db_harness(pool.clone());
    let jwt = login(&harness.app, username_of(&id)).await;

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/users", Some(&jwt), None).await;
    assert_eq!(status.as_u16(), 200, "admin may list users: {envelope}");

    UserRepo::new(pool.clone())
        .update_role(TEST_TENANT, &id, Role::Viewer)
        .await
        .expect("demote");

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/users", Some(&jwt), None).await;
    assert_eq!(
        status.as_u16(),
        403,
        "demoted token must lose access: {envelope}"
    );

    // Reverse proof: without the identity guard the same token still says admin,
    // so the 403 above comes from re-resolving the account, not from the claim.
    let claims_only = build_state(pool.clone(), GrantStore::new());
    let (status, _) = call(&claims_only.app, "GET", "/api/v1/users", Some(&jwt), None).await;
    assert_eq!(status.as_u16(), 200, "claim-only harness still sees admin");
}

#[tokio::test]
async fn revoked_token_is_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let id = create_user(&pool, Role::Admin, "a3-revoke").await;
    let harness = db_harness(pool);
    let jwt = login(&harness.app, username_of(&id)).await;

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/users/{id}/tokens/revoke"),
        Some(&jwt),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 204, "revoke: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/users", Some(&jwt), None).await;
    assert_eq!(status.as_u16(), 401, "revoked token: {envelope}");

    // Revocation is not a ban: a fresh login works again.
    let fresh = login(&harness.app, username_of(&id)).await;
    let (status, _) = call(&harness.app, "GET", "/api/v1/users", Some(&fresh), None).await;
    assert_eq!(status.as_u16(), 200, "new token after re-login");
}

#[tokio::test]
async fn deleted_user_token_is_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let id = create_user(&pool, Role::Viewer, "a3-deleted").await;
    let harness = db_harness(pool.clone());
    let jwt = login(&harness.app, username_of(&id)).await;

    let (status, _) = call(
        &harness.app,
        "GET",
        "/api/v1/auth/userinfo",
        Some(&jwt),
        None,
    )
    .await;
    assert_eq!(
        status.as_u16(),
        200,
        "viewer token works while the user exists"
    );

    UserRepo::new(pool)
        .delete(TEST_TENANT, &id)
        .await
        .expect("delete");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/auth/userinfo",
        Some(&jwt),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 401, "deleted user: {envelope}");
}

#[tokio::test]
async fn legacy_token_without_ver_still_works() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let id = create_user(&pool, Role::Admin, "a3-legacy").await;
    let harness = db_harness(pool);

    // `issue_token` omits the generation (ver = 0), exactly like a pre-A3 token.
    let jwt = harness
        .auth
        .issue_token(&id, TEST_TENANT, Role::Admin, Vec::new())
        .expect("sign");

    let (status, envelope) = call(&harness.app, "GET", "/api/v1/users", Some(&jwt), None).await;
    assert_eq!(status.as_u16(), 200, "legacy token stays valid: {envelope}");
}

#[tokio::test]
async fn revoke_requires_user_manage() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let target = create_user(&pool, Role::Viewer, "a3-target").await;
    let operator = create_user(&pool, Role::Operator, "a3-operator").await;
    let harness = db_harness(pool);
    let jwt = harness
        .auth
        .issue_token(&operator, TEST_TENANT, Role::Operator, Vec::new())
        .expect("sign");

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/users/{target}/tokens/revoke"),
        Some(&jwt),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "operator revoke: {envelope}");
}

#[tokio::test]
async fn revoke_tokens_is_recorded_but_not_reversible() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let id = create_user(&pool, Role::Admin, "a3-audit").await;
    let harness = db_harness(pool);
    let jwt = login(&harness.app, username_of(&id)).await;

    let (status, _) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/users/{id}/tokens/revoke"),
        Some(&jwt),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 204);

    // The revoked token is dead, so log in again to read the change log.
    let admin = login(&harness.app, username_of(&id)).await;
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=user.revoke_tokens&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = envelope["data"]["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["target"] == id.as_str()))
        .cloned()
        .unwrap_or_else(|| panic!("no user.revoke_tokens change: {envelope}"));
    assert_eq!(change["reversible"], false, "{change}");

    let change_id = change["id"].as_i64().expect("change id");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{change_id}/rollback"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 400, "not reversible: {envelope}");
}
