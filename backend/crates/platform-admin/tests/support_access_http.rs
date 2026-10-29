//! HTTP regression for §30 support access: time-boxed, read-only, audited.
//!
//! Real router + real PostgreSQL (`TEST_DATABASE_URL`), skipped when unset.
//! The point of these cases is the *shape* of the escarpment: one header swaps the
//! tenant, everything else is refused.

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

const OPEN_PATH: &str = "/api/v1/platform/support-sessions";

/// Request with an optional support-session header (the §30 mechanism).
async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    session: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"));
    if let Some(id) = session {
        builder = builder.header("x-support-session", id);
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
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn ensure_tenant(pool: &PgPool, id: &str) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(id).await.expect("lookup").is_none() {
        let _ = tenants.create(NewTenant::new(id, id)).await;
    }
}

async fn insert_source(pool: &PgPool, tenant: &str, id: &str) {
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) VALUES ($1, $2, $1, 'sqlite', '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(id)
    .bind(tenant)
    .execute(pool)
    .await
    .expect("insert datasource");
}

/// Open a window and return its id.
async fn open_session(app: &Router, bearer: &str, tenant: &str) -> String {
    let (status, envelope) = call(
        app,
        "POST",
        OPEN_PATH,
        bearer,
        None,
        Some(json!({ "tenant_id": tenant, "reason": "e2e troubleshooting" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open: {envelope}");
    envelope["data"]["id"]
        .as_str()
        .expect("session id")
        .to_string()
}

fn source_ids(envelope: &Value) -> Vec<String> {
    envelope["data"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["id"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn support_session_scopes_reads() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    let foreign_source = format!("s30-ds-{suffix}");
    ensure_tenant(&pool, &target).await;
    insert_source(&pool, &target, &foreign_source).await;

    let session = open_session(&harness.app, &admin, &target).await;

    let (status, plain) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources?page_size=100",
        &admin,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !source_ids(&plain).contains(&foreign_source),
        "without the header the operator still sees only their own tenant: {plain}"
    );

    let (status, scoped) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources?page_size=100",
        &admin,
        Some(&session),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "scoped read: {scoped}");
    assert_eq!(
        source_ids(&scoped),
        vec![foreign_source.clone()],
        "the window shows exactly the target tenant: {scoped}"
    );

    // Operator-side endpoints stay out of reach inside the window.
    let (status, _) = call(
        &harness.app,
        "GET",
        "/api/v1/tenants",
        &admin,
        Some(&session),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "no chaining of platform views"
    );

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn support_session_blocks_writes() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;
    let session = open_session(&harness.app, &admin, &target).await;

    // The data plane is the real reason the gate exists: a viewer still holds
    // `tool:call`, so without the read-only check this would dispatch.
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/tools/anything/call",
        &admin,
        Some(&session),
        Some(json!({ "arguments": {} })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "tool call: {envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only"),
        "tool calls must be refused as read-only, not dispatched: {envelope}"
    );

    let new_id = format!("s30-created-{suffix}");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &admin,
        Some(&session),
        Some(json!({
            "id": new_id,
            "name": "should not exist",
            "db_type": "sqlite",
            "credential_ref": { "type": "env", "var": "S30" },
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a support window is read-only: {envelope}"
    );
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only"),
        "the error must say read-only, not a plain forbidden: {envelope}"
    );

    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM datasources WHERE id = $1)")
            .bind(&new_id)
            .fetch_one(&pool)
            .await
            .expect("existence check");
    assert!(!exists, "nothing may be created through a support window");

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn expired_and_revoked_sessions_are_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;

    // Expiry is derived from the row, so moving `expires_at` back is enough —
    // no clock injection needed.
    let expired = open_session(&harness.app, &admin, &target).await;
    sqlx::query(
        "UPDATE support_sessions SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1",
    )
    .bind(&expired)
    .execute(&pool)
    .await
    .expect("expire");
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources",
        &admin,
        Some(&expired),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "expired: {envelope}");

    // Revocation takes effect on the very next request.
    let revoked = open_session(&harness.app, &admin, &target).await;
    let path = format!("{OPEN_PATH}/{revoked}");
    let (status, _) = call(&harness.app, "DELETE", &path, &admin, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "close must succeed");
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources",
        &admin,
        Some(&revoked),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "revoked: {envelope}");

    // Closing twice is a 404, not a silent success.
    let (status, _) = call(&harness.app, "DELETE", &path, &admin, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn session_is_bound_to_actor() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);
    // Same tenant, different user: a leaked id must not be usable.
    let other = harness
        .auth
        .issue_token("u-other", TEST_TENANT, Role::Admin, Vec::new())
        .expect("token");

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;
    let session = open_session(&harness.app, &admin, &target).await;

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources",
        &other,
        Some(&session),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "actor binding: {envelope}");

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn open_requires_reason_and_bounds() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;

    for reason in ["", "short", "1234567"] {
        let (status, envelope) = call(
            &harness.app,
            "POST",
            OPEN_PATH,
            &admin,
            None,
            Some(json!({ "tenant_id": target, "reason": reason })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "reason {reason:?}: {envelope}"
        );
    }

    for ttl in [59, 3601] {
        let (status, envelope) = call(
            &harness.app,
            "POST",
            OPEN_PATH,
            &admin,
            None,
            Some(json!({ "tenant_id": target, "reason": "bounds check", "ttl_secs": ttl })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "ttl {ttl}: {envelope}");
    }
    for ttl in [60, 3600] {
        let (status, envelope) = call(
            &harness.app,
            "POST",
            OPEN_PATH,
            &admin,
            None,
            Some(json!({ "tenant_id": target, "reason": "bounds check", "ttl_secs": ttl })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "ttl {ttl}: {envelope}");
        assert_eq!(envelope["data"]["ttl_secs"], ttl);
    }

    // Unknown tenant is a 400 for an operator (they can already list tenants).
    let (status, envelope) = call(
        &harness.app,
        "POST",
        OPEN_PATH,
        &admin,
        None,
        Some(json!({ "tenant_id": "no-such-tenant", "reason": "unknown tenant" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unknown tenant: {envelope}"
    );

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn open_is_operator_only() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;

    let foreign_admin = harness
        .auth
        .issue_token("u-b", "tenant-b", Role::Admin, Vec::new())
        .expect("token");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        OPEN_PATH,
        &foreign_admin,
        None,
        Some(json!({ "tenant_id": target, "reason": "should be refused" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "non-default tenant: {envelope}"
    );

    let viewer = token(&harness.auth, Role::Viewer);
    let (status, envelope) = call(
        &harness.app,
        "POST",
        OPEN_PATH,
        &viewer,
        None,
        Some(json!({ "tenant_id": target, "reason": "should be refused" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "viewer: {envelope}");

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn open_and_close_are_audited() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target = format!("s30-target-{suffix}");
    ensure_tenant(&pool, &target).await;

    let session = open_session(&harness.app, &admin, &target).await;
    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("{OPEN_PATH}/{session}"),
        &admin,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    for action in ["support.open", "support.close"] {
        let (target_column, reversible, after): (Option<String>, bool, Value) = sqlx::query_as(
            "SELECT target, reversible, after FROM admin_changes WHERE tenant_id = $1 AND action = $2 AND target = $3 ORDER BY id DESC LIMIT 1",
        )
        .bind(TEST_TENANT)
        .bind(action)
        .bind(&target)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("{action} must be recorded: {e}"));

        assert_eq!(target_column.as_deref(), Some(target.as_str()));
        assert!(!reversible, "{action} is not rollback-able");
        assert_eq!(after["target_tenant"], target);
    }

    TenantRepo::new(pool.clone())
        .delete_cascade(&target)
        .await
        .expect("cleanup");
}
