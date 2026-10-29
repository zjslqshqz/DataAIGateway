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

    // Explicit page size: the shared test DB accumulates users across binaries,
    // and the default page is 20.
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/users?page_size=100",
        Some(&admin),
        None,
    )
    .await;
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

/// Create a SQLite data source over the real router; returns its id (§22.7).
async fn create_datasource(app: &Router, bearer: &str, name: &str) -> String {
    let id = format!("a1-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let (status, envelope) = call(
        app,
        "POST",
        "/api/v1/datasources",
        Some(bearer),
        Some(json!({
            "id": id,
            "name": name,
            "db_type": "sqlite",
            "database": "/tmp/a1-admin-change.sqlite",
            "credential_ref": { "type": "env", "var": "A1_TEST_PW" },
            "readonly": true
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create datasource: {envelope}");
    id
}

#[tokio::test]
async fn datasource_update_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = create_datasource(&harness.app, &admin, "a1-original").await;

    let path = format!("/api/v1/datasources/{id}");
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &path,
        Some(&admin),
        Some(json!({
            "id": id,
            "name": "a1-renamed",
            "db_type": "sqlite",
            "database": "/tmp/a1-admin-change.sqlite",
            "readonly": true,
            "allowed_schemas": ["main"]
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "update datasource: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=datasource.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "datasource.update", &id)
        .unwrap_or_else(|| panic!("no datasource.update change for {id}: {envelope}"));
    assert_eq!(change["before"]["name"], "a1-original", "{change}");
    assert_eq!(change["after"]["name"], "a1-renamed", "{change}");
    assert_eq!(change["before"]["credential_kind"], "env", "{change}");
    assert_eq!(change["reversible"], true, "{change}");

    // §22.7: the log is readable with audit:read, so no credential material may
    // ever be stored there.
    let rendered = serde_json::to_string(&change).expect("serialize change");
    for forbidden in ["credential_enc", "password", "A1_TEST_PW"] {
        assert!(
            !rendered.contains(forbidden),
            "change log leaked {forbidden}: {rendered}"
        );
    }

    let change_id = change["id"].as_i64().expect("change id");
    let rollback = format!("/api/v1/admin-changes/{change_id}/rollback");
    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["name"], "a1-original",
        "rollback restored the previous name"
    );

    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 409, "second rollback: {envelope}");
}

#[tokio::test]
async fn datasource_status_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = create_datasource(&harness.app, &admin, "a1-status").await;
    let path = format!("/api/v1/datasources/{id}");

    let (status, envelope) = call(
        &harness.app,
        "PATCH",
        &path,
        Some(&admin),
        Some(json!({ "status": "disabled" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "disable: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=datasource.status&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "datasource.status", &id)
        .unwrap_or_else(|| panic!("no datasource.status change for {id}: {envelope}"));
    assert_eq!(change["before"]["status"], "enabled", "{change}");
    assert_eq!(change["after"]["status"], "disabled", "{change}");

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

    let (status, envelope) = call(&harness.app, "GET", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["status"], "enabled",
        "rollback re-enabled the source"
    );
}

#[tokio::test]
async fn tool_policy_change_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = create_datasource(&harness.app, &admin, "a1-policy").await;
    let name = format!("{id}_list_tables");
    let policy_path = format!("/api/v1/mcp/tools/{name}/policy");

    // First write: no previous row, so before.policy is null.
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &policy_path,
        Some(&admin),
        Some(json!({ "enabled": true, "max_rows": 25 })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "put policy: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=tool_policy.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "tool_policy.update", &name)
        .unwrap_or_else(|| panic!("no tool_policy change for {name}: {envelope}"));
    assert_eq!(change["before"]["policy"], Value::Null, "{change}");
    assert_eq!(change["before"]["datasource_id"], id.as_str(), "{change}");
    assert_eq!(change["after"]["policy"]["max_rows"], 25, "{change}");

    let first_id = change["id"].as_i64().expect("change id");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{first_id}/rollback"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &policy_path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["max_rows"],
        Value::Null,
        "rollback deleted the policy row, restoring the default"
    );

    // Second write, then a third: rolling the third back must restore the second.
    let (status, _) = call(
        &harness.app,
        "PUT",
        &policy_path,
        Some(&admin),
        Some(json!({ "enabled": true, "max_rows": 40 })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let (status, _) = call(
        &harness.app,
        "PUT",
        &policy_path,
        Some(&admin),
        Some(json!({ "enabled": true, "max_rows": 50 })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=tool_policy.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let latest = find_change(&envelope, "tool_policy.update", &name)
        .unwrap_or_else(|| panic!("no tool_policy change for {name}: {envelope}"));
    assert_eq!(latest["before"]["policy"]["max_rows"], 40, "{latest}");
    assert_eq!(latest["after"]["policy"]["max_rows"], 50, "{latest}");

    let latest_id = latest["id"].as_i64().expect("change id");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{latest_id}/rollback"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &policy_path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(
        envelope["data"]["max_rows"], 40,
        "rollback restored the previous policy row"
    );
}

#[tokio::test]
async fn datasource_rollback_requires_datasource_write() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = create_datasource(&harness.app, &admin, "a1-perm").await;
    let (status, _) = call(
        &harness.app,
        "PATCH",
        &format!("/api/v1/datasources/{id}"),
        Some(&admin),
        Some(json!({ "status": "disabled" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=datasource.status&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change_id = find_change(&envelope, "datasource.status", &id)
        .and_then(|change| change["id"].as_i64())
        .expect("change id");

    // An operator may read the log (audit:read); a viewer holds no
    // datasource:write, so it must not be able to undo a data-source write.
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

    let viewer = token(&harness.auth, Role::Viewer);
    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/admin-changes/{change_id}/rollback"),
        Some(&viewer),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 403, "viewer rollback: {envelope}");
}

#[tokio::test]
async fn tenant_update_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("a1-t-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "a1 original" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create tenant: {envelope}");

    let path = format!("/api/v1/tenants/{id}");
    let (status, envelope) = call(
        &harness.app,
        "PATCH",
        &path,
        Some(&admin),
        Some(json!({ "name": "a1 renamed" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "rename tenant: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=tenant.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "tenant.update", &id)
        .unwrap_or_else(|| panic!("no tenant.update change for {id}: {envelope}"));
    assert_eq!(change["before"]["name"], "a1 original", "{change}");
    assert_eq!(change["after"]["name"], "a1 renamed", "{change}");

    let change_id = change["id"].as_i64().expect("change id");
    let rollback = format!("/api/v1/admin-changes/{change_id}/rollback");
    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "rollback: {envelope}");

    let (status, envelope) = call(&harness.app, "GET", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(envelope["data"]["name"], "a1 original", "restored name");

    let (status, envelope) = call(&harness.app, "POST", &rollback, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 409, "second rollback: {envelope}");
}

#[tokio::test]
async fn api_key_create_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/api-keys",
        Some(&admin),
        Some(json!({ "name": "a1-key", "role": "viewer" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "create key: {envelope}");
    let key_id = envelope["data"]["key"]["id"]
        .as_str()
        .expect("key id")
        .to_string();

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=api_key.create&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "api_key.create", &key_id)
        .unwrap_or_else(|| panic!("no api_key.create change for {key_id}: {envelope}"));
    assert_eq!(change["before"], Value::Null, "{change}");
    assert_eq!(change["after"]["name"], "a1-key", "{change}");
    let rendered = serde_json::to_string(&change).expect("serialize change");
    for forbidden in ["raw_key", "pk_", "hash"] {
        assert!(
            !rendered.contains(forbidden),
            "change log leaked {forbidden}: {rendered}"
        );
    }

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
        call(&harness.app, "GET", "/api/v1/api-keys", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200);
    let key = envelope["data"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == key_id.as_str()))
        .expect("key still listed");
    assert!(
        !key["revoked_at"].is_null(),
        "rollback of a create must revoke the key: {key}"
    );
}

#[tokio::test]
async fn mcp_external_create_is_recorded_and_rolled_back() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let name = format!("a1ext{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/mcp/external",
        Some(&admin),
        Some(json!({
            "name": name,
            "url": "http://127.0.0.1:9/mcp",
            "transport": "http"
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create target: {envelope}");
    let target_id = envelope["data"]["id"]
        .as_str()
        .expect("target id")
        .to_string();

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=mcp_external.create&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change = find_change(&envelope, "mcp_external.create", &target_id)
        .unwrap_or_else(|| panic!("no mcp_external.create change for {target_id}: {envelope}"));
    assert_eq!(change["after"]["name"], name.as_str(), "{change}");
    assert_eq!(change["before"], Value::Null, "{change}");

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

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/mcp/external",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let still_there = envelope["data"]["items"]
        .as_array()
        .map(|items| items.iter().any(|item| item["id"] == target_id.as_str()))
        .unwrap_or(false);
    assert!(!still_there, "rollback removed the target: {envelope}");
}

#[tokio::test]
async fn identity_rollback_requires_matching_permission() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = format!("a1-tp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let (status, _) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "a1 perm" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    let (status, _) = call(
        &harness.app,
        "PATCH",
        &format!("/api/v1/tenants/{id}"),
        Some(&admin),
        Some(json!({ "name": "a1 perm renamed" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/admin-changes?action=tenant.update&page_size=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    let change_id = find_change(&envelope, "tenant.update", &id)
        .and_then(|change| change["id"].as_i64())
        .expect("change id");

    // Operators can read the log but hold no tenant:manage (§5.4).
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
