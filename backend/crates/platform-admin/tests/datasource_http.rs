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

/// Issue #359: deployments behind proxies that reject `DELETE` use the POST
/// alias, which must delete exactly like the original route. Removing the
/// alias makes this request answer 405, so the assertion is not vacuous.
#[tokio::test]
async fn post_delete_alias_removes_the_datasource() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("b359-user", TEST_TENANT, Role::Admin, Vec::new())
        .expect("issue admin token");
    let id = format!(
        "b359-ds-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    insert_source(&pool, TEST_TENANT, &id).await;

    let (status, envelope) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/datasources/{id}/delete"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "post alias: {envelope}");

    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM datasources WHERE id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .expect("count rows");
    assert_eq!(remaining, 0, "alias must delete the row");
}

// ---------------------------------------------------------------------------
// §46 SSH tunnel over the HTTP surface
// ---------------------------------------------------------------------------

const PIN: &str = "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho";

fn tunnel_body(id: &str, with_secret: bool, with_tunnel: bool) -> Value {
    let mut body = json!({
        "id": id,
        "name": "tunneled",
        "db_type": "postgres",
        "host": "pg.internal",
        "port": 5432,
        "database": "analytics",
        "username": "reader",
        "password": "db-pass",
        "readonly": true,
        "allowed_schemas": ["public"]
    });
    if with_tunnel {
        body["ssh_tunnel"] = json!({
            "host": "bastion.example.com",
            "port": 22,
            "user": "gateway",
            "auth": "password",
            "host_key_sha256": PIN,
            "connect_timeout_secs": 1,
            "keepalive_secs": 30
        });
    }
    if with_secret {
        body["ssh_password"] = json!("ssh-pass");
    }
    body
}

/// §46.1: the tunnel is accepted, the secret is stored, and **nothing secret**
/// comes back in the response.
#[tokio::test]
async fn create_with_tunnel_persists_and_redacts() {
    let Some(pool) = live_pool().await else {
        return;
    };
    std::env::set_var("PLATFORM_SSH_TUNNEL_ENABLED", "true");
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let token = harness
        .auth
        .issue_token("t46-user", TEST_TENANT, Role::Admin, Vec::new())
        .expect("token");
    let id = format!("t46-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &token,
        Some(tunnel_body(&id, true, true)),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create: {envelope}");
    let data = &envelope["data"];
    assert_eq!(data["ssh_tunnel"]["host"], "bastion.example.com");
    assert_eq!(data["has_ssh_secret"], true);
    let text = envelope.to_string();
    for forbidden in ["ssh_password", "ssh_private_key", "ciphertext", "nonce"] {
        assert!(
            !text.contains(forbidden),
            "response leaked {forbidden}: {text}"
        );
    }

    // Update without a new secret keeps the stored one (§46.1 #4).
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &format!("/api/v1/datasources/{id}"),
        &token,
        Some(tunnel_body(&id, false, true)),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "update: {envelope}");
    assert_eq!(envelope["data"]["has_ssh_secret"], true, "{envelope}");

    // Dropping ssh_tunnel clears all three columns.
    let (status, envelope) = call(
        &harness.app,
        "PUT",
        &format!("/api/v1/datasources/{id}"),
        &token,
        Some(tunnel_body(&id, false, false)),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "clear: {envelope}");
    assert_eq!(envelope["data"]["has_ssh_secret"], false, "{envelope}");
    assert!(envelope["data"]["ssh_tunnel"].is_null(), "{envelope}");
}

/// §46.2: the shape rejections the UI relies on.
#[tokio::test]
async fn tunnel_validation_is_400() {
    let Some(pool) = live_pool().await else {
        return;
    };
    std::env::set_var("PLATFORM_SSH_TUNNEL_ENABLED", "true");
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let token = harness
        .auth
        .issue_token("t46-user2", TEST_TENANT, Role::Admin, Vec::new())
        .expect("token");

    let id = format!("t46v-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "sqlite plus tunnel",
            {
                let mut b = tunnel_body(&id, true, true);
                b["db_type"] = json!("sqlite");
                b["database"] = json!("/tmp/x.sqlite");
                b
            },
            "sqlite",
        ),
        (
            "bad pin",
            {
                let mut b = tunnel_body(&id, true, true);
                b["ssh_tunnel"]["host_key_sha256"] = json!("SHA256:short");
                b
            },
            "host_key_sha256",
        ),
        (
            "missing secret",
            tunnel_body(&id, false, true),
            "ssh_password",
        ),
    ];

    for (label, body, needle) in cases {
        let (status, envelope) = call(
            &harness.app,
            "POST",
            "/api/v1/datasources",
            &token,
            Some(body),
        )
        .await;
        assert_eq!(status.as_u16(), 400, "{label}: {envelope}");
        assert_eq!(
            envelope["data"]["error"]["code"], "invalid_argument",
            "{label}: {envelope}"
        );
        assert!(
            envelope["message"]
                .as_str()
                .unwrap_or_default()
                .contains(needle),
            "{label}: expected message to mention {needle}, got {envelope}"
        );
    }
}

/// §47.3: a MySQL source without a database would pass the form and then fail
/// every schema-less catalog call with `missing_default_schema`. Reject it at
/// both the save and the unsaved-probe endpoints.
#[tokio::test]
async fn mysql_without_database_is_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("b47-user", TEST_TENANT, Role::Admin, Vec::new())
        .expect("issue token");

    let id = format!("b47-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let body = json!({
        "id": id,
        "name": "mysql-no-database",
        "db_type": "mysql",
        "host": "127.0.0.1",
        "port": 3306,
        "username": "root",
        "password": "secret",
        "readonly": true
    });

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &admin,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "create: {envelope}");
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("database is required for mysql data sources"),
        "{envelope}"
    );

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources/test",
        &admin,
        Some(json!({
            "db_type": "mysql",
            "host": "127.0.0.1",
            "port": 3306,
            "username": "root",
            "password": "secret"
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "test: {envelope}");

    // Nothing was persisted by the rejected create.
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM datasources WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

// ---------------------------------------------------------------------------
// §48.1 health snapshot: the list must never probe inline
// ---------------------------------------------------------------------------

/// Create a real SQLite database file so a read-only pool can open it.
async fn sqlite_file() -> (std::path::PathBuf, String) {
    let path =
        std::env::temp_dir().join(format!("issue335-{}.sqlite", uuid::Uuid::new_v4().simple()));
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let setup = sqlx::SqlitePool::connect_with(opts)
        .await
        .expect("create sqlite file");
    sqlx::query("CREATE TABLE t (id INTEGER)")
        .execute(&setup)
        .await
        .expect("create table");
    setup.close().await;
    let database = path.to_string_lossy().to_string();
    (path, database)
}

fn find_item<'a>(envelope: &'a Value, id: &str) -> &'a Value {
    envelope["data"]["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("datasource {id} not in list: {envelope}"))
}

/// §48.1 reverse guard: before any probe the list returns `health: null` even
/// though the source is registered and reachable. If list went back to probing
/// inline, this assertion flips to a report and fails.
#[tokio::test]
async fn list_health_is_a_snapshot_then_serves_warmed_cache() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s48-user", TEST_TENANT, Role::Admin, Vec::new())
        .expect("issue token");
    let (path, database) = sqlite_file().await;
    let id = format!("s48-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &admin,
        Some(json!({
            "id": id,
            "name": "snapshot-source",
            "db_type": "sqlite",
            "database": database,
            "credential_ref": { "type": "env", "var": "S48_UNUSED" },
            "readonly": true
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "create: {envelope}");

    let (status, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources?page=1&page_size=100",
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "list: {envelope}");
    assert!(
        find_item(&envelope, &id)["health"].is_null(),
        "list must not probe inline before the first snapshot: {envelope}"
    );

    // Warm the snapshot the way the background reporter does.
    let report = harness
        .state
        .registry
        .health_check(&id)
        .await
        .expect("registered pool");
    assert_eq!(report.status, platform_core::HealthStatus::Healthy);

    let (_, envelope) = call(
        &harness.app,
        "GET",
        "/api/v1/datasources?page=1&page_size=100",
        &admin,
        None,
    )
    .await;
    let health = &find_item(&envelope, &id)["health"];
    assert_eq!(health["status"], "healthy", "{envelope}");
    assert!(
        health["server_version"]
            .as_str()
            .unwrap_or_default()
            .starts_with('3'),
        "sqlite version expected: {envelope}"
    );

    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/datasources/{id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200);
    assert!(
        harness.state.registry.cached_health(&id).is_none(),
        "removal must drop the snapshot"
    );
    let _ = std::fs::remove_file(path);
}

/// A source whose pool could not be opened (broken/unreachable) is still a
/// persisted row and must be deletable; deletion never depends on health.
#[tokio::test]
async fn broken_source_is_deletable() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = harness
        .auth
        .issue_token("s48-del", TEST_TENANT, Role::Admin, Vec::new())
        .expect("issue token");
    let id = format!(
        "s48-del-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let missing = std::env::temp_dir().join(format!("missing-{id}.sqlite"));

    let (status, envelope) = call(
        &harness.app,
        "POST",
        "/api/v1/datasources",
        &admin,
        Some(json!({
            "id": id,
            "name": "broken-source",
            "db_type": "sqlite",
            "database": missing.to_string_lossy(),
            "credential_ref": { "type": "env", "var": "S48_UNUSED" },
            "readonly": true
        })),
    )
    .await;
    assert_eq!(
        status.as_u16(),
        200,
        "create persists despite pool failure: {envelope}"
    );

    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/datasources/{id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200);

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM datasources WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
