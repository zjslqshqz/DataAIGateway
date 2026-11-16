//! C1 — HTTP regression for the SQL read-only precheck endpoint
//! (`POST /api/v1/mcp/sql/precheck`, `docs/interfaces.md` §15.1).
//!
//! `docs/progress.md` §7.9 recorded that the two failure branches — "data source
//! not found → `404`" and "caller lacks `tool:call` → `403`" — were only covered
//! by an end-to-end smoke run, with no regression protection because
//! `platform-admin` had no HTTP test harness. This file uses `tests/support` to
//! close both gaps by driving the real router.
//!
//! * The `403` case rejects inside authorization, before any storage access, so
//!   it runs in a plain `cargo test` with a lazy pool.
//! * The `404` case performs a real `DataSourceRepo::get`, so it needs the
//!   platform DB; it is skipped when `TEST_DATABASE_URL` / `DATABASE_URL` is
//!   unset, matching `tests/audit_sink.rs`.

mod support;

use chrono::Utc;
use platform_core::{DataSourceStatus, DatabaseType, GrantStore, Role};
use platform_storage::{DataSourceRecord, DataSourceRepo, NewTenant, TenantRepo};
use serde_json::json;
use sqlx::PgPool;

use support::{build_state, deny_tool_call, lazy_pool, live_pool, post_json, token, Harness};

const PRECHECK_PATH: &str = "/api/v1/mcp/sql/precheck";

fn precheck_body() -> serde_json::Value {
    json!({ "datasource_id": "ghost-ds", "sql": "SELECT 1" })
}

/// A caller explicitly denied `tool:call` is rejected with `403` — the shared
/// §11 grant store is what narrows the role, and the response uses the standard
/// `{ code, data, message }` envelope.
#[tokio::test]
async fn precheck_without_tool_call_permission_is_403() {
    // Every role is granted `tool:call` by the legacy matrix, so an explicit
    // deny is required to reach this branch.
    let grants = GrantStore::new();
    deny_tool_call(&grants, Role::Operator);

    let harness = build_state(lazy_pool(), grants);
    let bearer = token(&harness.auth, Role::Operator);

    let (status, envelope) =
        post_json(&harness.app, PRECHECK_PATH, Some(&bearer), precheck_body()).await;

    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
    assert_eq!(envelope["message"], "forbidden");
    // The request must not even reach the (unreachable) database: authorization
    // runs first, so the lazy pool is never touched.
}

/// An authenticated caller with `tool:call` but an unknown data source gets
/// `404` — the lookup returns `None` and maps to `DataSourceNotFound`.
#[tokio::test]
async fn precheck_unknown_datasource_is_404() {
    let Some(pool) = live_pool().await else {
        // No platform DB in this environment — the `403` case still covers the
        // authorization branch, and this one returns once a DB is provided.
        return;
    };

    let harness = build_state(pool, GrantStore::new());
    let bearer = token(&harness.auth, Role::Admin);

    let (status, envelope) =
        post_json(&harness.app, PRECHECK_PATH, Some(&bearer), precheck_body()).await;

    assert_eq!(status.as_u16(), 404, "envelope: {envelope}");
    assert_eq!(envelope["code"], 404);
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("ghost-ds"),
        "message should name the missing data source: {envelope}"
    );
}

/// A missing / malformed bearer token is `401`, before authorization is even
/// considered — the `require_auth` middleware boundary.
#[tokio::test]
async fn precheck_without_a_token_is_401() {
    let harness = build_state(lazy_pool(), GrantStore::new());

    let (status, envelope) = post_json(&harness.app, PRECHECK_PATH, None, precheck_body()).await;

    assert_eq!(status.as_u16(), 401, "envelope: {envelope}");
    assert_eq!(envelope["code"], 401);
}

/// A fresh tenant per test, so the data source below never collides with a
/// concurrent run against the same database.
async fn fresh_tenant(pool: &PgPool, label: &str) -> String {
    let id = format!("{label}-{}", uuid::Uuid::new_v4());
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(&id, label))
        .await
        .expect("tenant should be created")
        .id
}

fn admin_token(harness: &Harness, tenant: &str) -> String {
    harness
        .auth
        .issue_token("b1-user", tenant, Role::Admin, Vec::new())
        .expect("token should sign")
}

/// A Postgres source that only allows the `public` schema.
fn public_only_source(id: &str, tenant: &str) -> DataSourceRecord {
    DataSourceRecord {
        id: id.into(),
        tenant_id: tenant.into(),
        name: "b1-public-only".into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("app".into()),
        username: Some("readonly".into()),
        credential_ref: json!({ "type": "env", "var": "PG_PASSWORD" }),
        credential_enc: None,
        key_version: None,
        pool_config: json!({}),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        tags: Vec::new(),
    }
}

/// B1 (`docs/interfaces.md` §8.3 #6): the precheck runs the same guard with the
/// data source's own `allowed_schemas`, so a statement it rejects can never be
/// accepted later by `execute_query`.
///
/// Reverse case: with the allow-list ignored (the pre-B1 behaviour) both bodies
/// answer `allowed: true` and the first assertion goes red.
#[tokio::test]
async fn precheck_honours_the_datasource_schema_allow_list() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "b1-precheck").await;
    let datasource = format!("b1-ds-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    DataSourceRepo::new(pool.clone())
        .save(&public_only_source(&datasource, &tenant))
        .await
        .expect("data source should be saved");

    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, envelope) = post_json(
        &harness.app,
        PRECHECK_PATH,
        Some(&bearer),
        json!({ "datasource_id": datasource, "sql": "SELECT * FROM secret.users" }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["allowed"], json!(false));
    assert!(
        envelope["data"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("schema `secret` is not allowed"),
        "reason should name the rejected schema: {envelope}"
    );

    let (status, envelope) = post_json(
        &harness.app,
        PRECHECK_PATH,
        Some(&bearer),
        json!({ "datasource_id": datasource, "sql": "SELECT * FROM public.users" }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["allowed"], json!(true));
}

/// §49: the precheck shares the `execute_query` guard, so an empty allow-list
/// permits `information_schema` but keeps the other system schemas denied; a
/// scoped source still needs the catalog listed explicitly.
#[tokio::test]
async fn precheck_catalog_schema_follows_the_allow_list() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "b49-precheck").await;

    let open_id = format!(
        "b49-open-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let mut open = public_only_source(&open_id, &tenant);
    open.allowed_schemas = Vec::new();
    DataSourceRepo::new(pool.clone())
        .save(&open)
        .await
        .expect("open data source should be saved");

    let scoped_id = format!(
        "b49-scoped-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    DataSourceRepo::new(pool.clone())
        .save(&public_only_source(&scoped_id, &tenant))
        .await
        .expect("scoped data source should be saved");

    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, envelope) = post_json(
        &harness.app,
        PRECHECK_PATH,
        Some(&bearer),
        json!({
            "datasource_id": open_id,
            "sql": "SELECT table_name FROM information_schema.tables"
        }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["allowed"], json!(true), "{envelope}");

    let (status, envelope) = post_json(
        &harness.app,
        PRECHECK_PATH,
        Some(&bearer),
        json!({ "datasource_id": open_id, "sql": "SELECT * FROM pg_catalog.pg_class" }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["allowed"], json!(false), "{envelope}");
    assert!(
        envelope["data"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("pg_catalog"),
        "{envelope}"
    );

    let (status, envelope) = post_json(
        &harness.app,
        PRECHECK_PATH,
        Some(&bearer),
        json!({
            "datasource_id": scoped_id,
            "sql": "SELECT table_name FROM information_schema.tables"
        }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {envelope}");
    assert_eq!(envelope["data"]["allowed"], json!(false), "{envelope}");
    assert!(
        envelope["data"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("information_schema"),
        "{envelope}"
    );
}
