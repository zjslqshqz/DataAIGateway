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
//! (no `tenant:manage`) → 403.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{AppConfig, GrantStore, Role};
use platform_storage::{NewUser, CSV_HEADER};
use serde_json::{json, Value};
use tower::ServiceExt;

use support::{build_state, lazy_pool, live_pool, token};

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

    // List is paginated and **newest-first** (§5.4): the just-created tenant
    // must land on page 1 — that ordering is exactly what this test locks in.
    let (status, envelope) = call(&harness.app, "GET", "/api/v1/tenants", Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "list envelope: {envelope}");
    assert!(
        envelope["data"]["total"].as_u64().unwrap_or(0) >= 1,
        "list should count at least the new tenant: {envelope}"
    );
    assert!(
        envelope["data"]["items"]
            .as_array()
            .is_some_and(|a| a.iter().any(|t| t["id"] == id)),
        "newest-first: the just-created tenant `{id}` must appear on page 1: {envelope}"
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

/// FE1 (§2.1): `sort_by` is whitelisted per endpoint, `order` accepts only
/// `asc` / `desc`, and a valid sort keeps the §2 page envelope unchanged.
#[tokio::test]
async fn tenant_list_validates_sort_whitelist() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    for query in ["sort_by=id&order=asc", "sort_by=name&order=sideways"] {
        let path = format!("/api/v1/tenants?{query}");
        let (status, envelope) = call(&harness.app, "GET", &path, Some(&admin), None).await;
        assert_eq!(
            status.as_u16(),
            400,
            "{query} should be rejected: {envelope}"
        );
        assert_eq!(envelope["code"], 400);
    }

    // A whitelisted sort keeps `{items,total,page,page_size}` intact.
    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/tenants?sort_by=name&order=asc&page=1&page_size=5",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "sorted envelope: {envelope}");
    assert!(envelope["data"]["items"].is_array());
    assert_eq!(envelope["data"]["page"], 1);
    assert_eq!(envelope["data"]["page_size"], 5);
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
    // platform-operator guard rejects it with 403 (§5.4). Since BE1 such a user
    // can really log in (multi-tenant login), so this branch is reachable in
    // production, not just in tests.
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
    // Viewer lacks `tenant:manage` (§5.4 / §11.1) — the rule that actually guards §5.4.
    let viewer = token(&harness.auth, Role::Viewer);

    let (status, envelope) =
        call(&harness.app, "GET", "/api/v1/tenants", Some(&viewer), None).await;
    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
}

/// Point the **hot** config at `dir`, the way an operator would (§5.4.1 reads
/// `state.hot.current().audit.archive_dir`, not the startup snapshot).
fn set_archive_dir(harness: &support::Harness, dir: &std::path::Path) {
    let cfg: AppConfig = serde_json::from_value(json!({
        "database": {
            "url": "postgres://harness-noop/c1",
            "max_connections": 2,
            "acquire_timeout_secs": 5
        },
        "audit": { "archive_dir": dir.to_string_lossy() }
    }))
    .expect("AppConfig should deserialize from JSON");
    harness.state.hot.store(cfg);
}

/// BE4 (§5.4.1): `cascade=true` is a destructive operation, so `confirm` must
/// repeat the tenant id exactly — missing or different is a `400`, rejected
/// before any storage or filesystem access (hence the lazy pool).
#[tokio::test]
async fn cascade_requires_matching_confirm() {
    let harness = build_state(lazy_pool(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    for path in [
        "/api/v1/tenants/acme?cascade=true",
        "/api/v1/tenants/acme?cascade=true&confirm=other",
        "/api/v1/tenants/acme?cascade=true&confirm=",
        "/api/v1/tenants/acme?cascade=true&confirm=Acme",
    ] {
        let (status, envelope) = call(&harness.app, "DELETE", path, Some(&admin), None).await;
        assert_eq!(status.as_u16(), 400, "`{path}` envelope: {envelope}");
        assert_eq!(envelope["code"], 400);
    }
}

/// The `default` tenant stays undeletable on **both** channels.
#[tokio::test]
async fn default_tenant_cannot_be_cascade_deleted() {
    let harness = build_state(lazy_pool(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "DELETE",
        "/api/v1/tenants/default?cascade=true&confirm=default",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 409, "envelope: {envelope}");
    assert_eq!(envelope["code"], 409);
}

/// No archive directory ⇒ `409` with the "configure it first" hint, even for a
/// tenant that does not exist: the check comes before any lookup.
#[tokio::test]
async fn cascade_requires_configured_archive_dir() {
    let harness = build_state(lazy_pool(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let (status, envelope) = call(
        &harness.app,
        "DELETE",
        "/api/v1/tenants/ghost?cascade=true&confirm=ghost",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 409, "envelope: {envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .is_some_and(|m| m.contains("archive_dir")),
        "the message must name the missing setting: {envelope}"
    );
}

/// Unknown tenant: `404` and **no** archive directory is created.
#[tokio::test]
async fn cascade_unknown_tenant_is_404_without_archive() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = fresh_id("ghost");
    let dir = std::env::temp_dir().join(format!("dsrc-cascade-{}", uuid::Uuid::new_v4()));
    set_archive_dir(&harness, &dir);

    let path = format!("/api/v1/tenants/{id}?cascade=true&confirm={id}");
    let (status, envelope) = call(&harness.app, "DELETE", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 404, "envelope: {envelope}");
    assert!(
        !dir.join(format!("tenant-{id}")).exists(),
        "a 404 must not leave an archive behind"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The happy path: audit rows are archived to a §17.2 CSV **before** deletion,
/// the response reports per-table counts and the archive path, and the tenant is
/// gone afterwards.
#[tokio::test]
async fn cascade_deletes_tenant_after_archiving_audit() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let id = fresh_id("cascade");
    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/tenants",
        Some(&admin),
        Some(json!({ "id": id, "name": "Cascade Co" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create envelope: {envelope}");

    let ds_id = format!("ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    sqlx::query(
        "INSERT INTO users (id, tenant_id, username, password_hash, role) \
         VALUES ($1, $2, 'cascade-user', 'hash', 'admin')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&id)
    .execute(&pool)
    .await
    .expect("seed user");
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, 'cascade-ds', 'postgres', '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(&ds_id)
    .bind(&id)
    .execute(&pool)
    .await
    .expect("seed datasource");
    sqlx::query(
        "INSERT INTO audit_logs (tenant_id, tool_name, status) \
         VALUES ($1, 'cascade-marker', 'ok')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .expect("seed audit");

    let dir = std::env::temp_dir().join(format!("dsrc-cascade-{}", uuid::Uuid::new_v4()));
    set_archive_dir(&harness, &dir);

    let path = format!("/api/v1/tenants/{id}?cascade=true&confirm={id}");
    let (status, envelope) = call(&harness.app, "DELETE", &path, Some(&admin), None).await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["tenant_id"], id);
    assert_eq!(envelope["data"]["deleted"]["users"], 1);
    assert_eq!(envelope["data"]["deleted"]["datasources"], 1);
    assert_eq!(envelope["data"]["deleted"]["audit_logs"], 1);
    assert_eq!(envelope["data"]["deleted"]["tenants"], 1);
    assert_eq!(envelope["data"]["archive"]["rows"], 1);

    let archive_path = envelope["data"]["archive"]["path"]
        .as_str()
        .expect("archive path")
        .to_string();
    let text = std::fs::read_to_string(&archive_path).expect("archive file exists");
    assert_eq!(
        text.lines().next().expect("header"),
        CSV_HEADER.join(","),
        "column order is frozen by §17.2"
    );
    assert!(text.contains("cascade-marker"), "archived row: {text}");
    assert!(
        archive_path.contains(&format!("tenant-{id}")),
        "one archive directory per tenant: {archive_path}"
    );

    let (status, _) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/tenants/{id}"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "tenant must be gone");

    std::fs::remove_dir_all(&dir).ok();
}
