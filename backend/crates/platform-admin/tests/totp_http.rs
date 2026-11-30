//! §51 TOTP two-step login over the real router + real PostgreSQL.
//!
//! Skipped (early return) unless `TEST_DATABASE_URL` is set. Each test uses a
//! unique username so the process-wide login limiter never couples them.

mod support;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use platform_auth::{hash_password, totp};
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, NewUser, TenantRepo, User, UserRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::net::SocketAddr;
use tower::ServiceExt;

use support::{build_state, live_pool, Harness, TEST_TENANT};

const PASSWORD: &str = "s3cret-pw";

fn addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 45454))
}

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
            .extension(ConnectInfo(addr()))
            .body(Body::from(body.to_string())),
        None => builder.extension(ConnectInfo(addr())).body(Body::empty()),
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

async fn new_user(pool: &PgPool, role: Role) -> (User, String) {
    let username = format!("totp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let user = UserRepo::new(pool.clone())
        .create(NewUser::new(
            uuid::Uuid::new_v4().to_string(),
            TEST_TENANT,
            username.clone(),
            hash_password(PASSWORD).expect("hash password"),
            role,
        ))
        .await
        .expect("create user");
    (user, username)
}

fn code_for(secret_b32: &str) -> String {
    let secret = totp::base32_decode(secret_b32).expect("base32 secret");
    let now = Utc::now().timestamp().max(0) as u64;
    totp::code_at(&secret, now).expect("totp code")
}

async fn login(app: &Router, username: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(json!({ "username": username, "password": PASSWORD })),
    )
    .await
}

/// Turn a fresh account into a TOTP-enabled one and return the plaintext secret.
async fn enable_totp(harness: &Harness, user: &User) -> String {
    let token = harness
        .auth
        .issue_token(user.id.clone(), TEST_TENANT, user.role, Vec::new())
        .expect("session token");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/setup",
        Some(&token),
        Some(json!({ "password": PASSWORD })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "setup: {envelope}");
    let secret = envelope["data"]["secret"]
        .as_str()
        .expect("secret")
        .to_string();
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/activate",
        Some(&token),
        Some(json!({ "code": code_for(&secret) })),
    )
    .await;
    assert_eq!(status.as_u16(), 204, "activate: {envelope}");
    secret
}

#[tokio::test]
async fn non_totp_login_response_is_unchanged() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let (_user, username) = new_user(&pool, Role::Viewer).await;

    let (status, envelope) = login(&harness.app, &username).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["totp_required"], false, "{envelope}");
    assert!(data["token"].as_str().is_some_and(|t| !t.is_empty()));
    assert_eq!(data["role"], "viewer");
    assert_eq!(data["tenant_id"], TEST_TENANT);
    assert!(data["expires_at"].as_i64().is_some());
    assert!(data.get("challenge").is_none());
}

#[tokio::test]
async fn setup_requires_password_and_then_two_step_login_works() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let (user, username) = new_user(&pool, Role::Operator).await;
    let token = harness
        .auth
        .issue_token(user.id.clone(), TEST_TENANT, user.role, Vec::new())
        .unwrap();

    // Wrong password: 400, never 401 (the SPA would log the user out).
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/setup",
        Some(&token),
        Some(json!({ "password": "wrong" })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "setup without password: {envelope}");

    let secret = enable_totp(&harness, &user).await;

    // Step 1 now yields a challenge and no session.
    let (status, envelope) = login(&harness.app, &username).await;
    assert_eq!(status.as_u16(), 200, "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["totp_required"], true, "{envelope}");
    assert!(data.get("token").is_none(), "no session before TOTP");
    let challenge = data["challenge"].as_str().expect("challenge").to_string();
    assert!(data["challenge_expires_at"].as_i64().is_some());

    // Wrong code: 400 and still no token.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/login/totp",
        None,
        Some(json!({ "challenge": challenge, "code": "000000" })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "wrong code: {envelope}");

    // Correct code: session; the same step cannot be used again.
    let code = code_for(&secret);
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/login/totp",
        None,
        Some(json!({ "challenge": challenge, "code": code })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "correct code: {envelope}");
    assert_eq!(envelope["data"]["totp_required"], false);
    assert!(envelope["data"]["token"]
        .as_str()
        .is_some_and(|t| !t.is_empty()));

    let (_, envelope) = login(&harness.app, &username).await;
    let next = envelope["data"]["challenge"]
        .as_str()
        .expect("fresh challenge")
        .to_string();
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/login/totp",
        None,
        Some(json!({ "challenge": next, "code": code })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "replayed code: {envelope}");
    assert_eq!(envelope["code"], 400);
}

#[tokio::test]
async fn forged_challenge_is_400_and_revocation_invalidates_a_live_one() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let (user, username) = new_user(&pool, Role::Viewer).await;
    let secret = enable_totp(&harness, &user).await;

    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/login/totp",
        None,
        Some(json!({ "challenge": "forged", "code": code_for(&secret) })),
    )
    .await;
    assert_eq!(status.as_u16(), 400);

    let (_, envelope) = login(&harness.app, &username).await;
    let challenge = envelope["data"]["challenge"]
        .as_str()
        .expect("challenge")
        .to_string();
    UserRepo::new(pool.clone())
        .bump_token_version(TEST_TENANT, &user.id)
        .await
        .unwrap();
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/login/totp",
        None,
        Some(json!({ "challenge": challenge, "code": code_for(&secret) })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "revoked challenge: {envelope}");
}

#[tokio::test]
async fn disable_requires_password_and_code() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let (user, username) = new_user(&pool, Role::Viewer).await;
    let secret = enable_totp(&harness, &user).await;
    let token = harness
        .auth
        .issue_token(user.id.clone(), TEST_TENANT, user.role, Vec::new())
        .unwrap();

    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/disable",
        Some(&token),
        Some(json!({ "password": "wrong", "code": code_for(&secret) })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "password is required");

    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/disable",
        Some(&token),
        Some(json!({ "password": PASSWORD, "code": "000000" })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "code is required");

    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/auth/totp/disable",
        Some(&token),
        Some(json!({ "password": PASSWORD, "code": code_for(&secret) })),
    )
    .await;
    assert_eq!(status.as_u16(), 204);

    let (status, envelope) = login(&harness.app, &username).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(envelope["data"]["totp_required"], false);
}

#[tokio::test]
async fn admin_reset_allows_login_without_code_and_is_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let (target, target_name) = new_user(&pool, Role::Viewer).await;
    enable_totp(&harness, &target).await;

    let admin = harness
        .auth
        .issue_token("reset-admin", TEST_TENANT, Role::Admin, Vec::new())
        .unwrap();
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/users/{}/totp/reset", target.id),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 204, "reset: {envelope}");

    let (status, envelope) = login(&harness.app, &target_name).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(envelope["data"]["totp_required"], false);
    assert!(envelope["data"]["token"].is_string());

    // A token from another tenant cannot see the target (404, not 403).
    let outsider = harness
        .auth
        .issue_token("outsider", "another-tenant", Role::Admin, Vec::new())
        .unwrap();
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/users/{}/totp/reset", target.id),
        Some(&outsider),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross-tenant reset: {envelope}");
}
