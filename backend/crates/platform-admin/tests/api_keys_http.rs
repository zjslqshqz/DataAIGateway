//! M10 P0-2 — HTTP regression for the API key management endpoints
//! (`GET/POST /api/v1/api-keys`, `DELETE /api/v1/api-keys/{id}`,
//! `docs/interfaces.md` §18.2).
//!
//! `docs/progress.md` §7.12 recorded that P0-2 shipped with only unit coverage
//! (the pure `ensure_role_ceiling` / `rank` helpers) and no HTTP-level checks
//! for the 201 / 403 / 400 / 404 paths. This file closes that gap by driving the
//! real router through `tests/support`.
//!
//! * Branches that reject before any storage access — missing `settings:manage`,
//!   the role ceiling, request validation — run in a plain `cargo test` against a
//!   lazy pool, so they are covered without a database.
//! * Branches that read or write `api_keys` need the platform DB; they are
//!   skipped (early return) unless `TEST_DATABASE_URL` is set, matching
//!   `tests/audit_sink.rs`. No `DATABASE_URL` fallback.
//! * Every DB test creates its own tenant, so list assertions can check **exact
//!   counts** instead of "not empty" and cannot be perturbed by other rows.

mod support;

use chrono::Utc;
use platform_core::{DataSourceStatus, DatabaseType, Grant, GrantKind, Role};
use platform_core::{GrantStore, GrantTable};
use platform_storage::{
    hash_api_key, ApiKeyRepo, DataSourceRecord, DataSourceRepo, NewApiKey, NewTenant, TenantRepo,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use support::{
    build_state, delete_json, get_json, lazy_pool, live_pool, post_json, token, Harness,
    TEST_TENANT,
};

const KEYS_PATH: &str = "/api/v1/api-keys";

/// A fresh tenant per test: exact-count assertions then only see this test's rows.
async fn fresh_tenant(pool: &PgPool, label: &str) -> String {
    let id = format!("{label}-{}", uuid::Uuid::new_v4());
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(&id, label))
        .await
        .expect("tenant should be created")
        .id
}

/// A token whose `tenant_id` is `tenant` — the harness `token()` helper is
/// pinned to the shared default tenant, which these tests deliberately avoid.
fn admin_token(harness: &Harness, tenant: &str) -> String {
    harness
        .auth
        .issue_token("m10-user", tenant, Role::Admin, Vec::new())
        .expect("token should sign")
}

fn key_ids(list_envelope: &Value) -> Vec<String> {
    list_envelope["data"]
        .as_array()
        .expect("list payload is an array")
        .iter()
        .map(|item| item["id"].as_str().expect("key id").to_string())
        .collect()
}

/// §18.2: `201` carries `{ key, raw_key }`; every later read (`GET`) must not.
/// The stored row keeps only the SHA-256 digest from `hash_api_key`.
#[tokio::test]
async fn create_returns_the_plaintext_exactly_once_and_stores_only_its_hash() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-key-create").await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, created) = post_json(
        &harness.app,
        KEYS_PATH,
        Some(&bearer),
        json!({ "name": "agent-ci", "role": "operator" }),
    )
    .await;

    assert_eq!(status.as_u16(), 201, "envelope: {created}");
    assert_eq!(created["code"], 0);

    let payload = &created["data"];
    let raw = payload["raw_key"]
        .as_str()
        .expect("raw_key is present once");
    // §18.2 wire format: `pk_` + 32 lowercase hex characters.
    assert!(raw.starts_with("pk_"), "raw key must start with pk_: {raw}");
    assert_eq!(raw.len(), 35, "pk_ + 32 hex chars: {raw}");
    assert!(
        raw[3..]
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "suffix must be lowercase hex: {raw}"
    );

    let key = &payload["key"];
    assert_eq!(key["name"], "agent-ci");
    assert_eq!(key["role"], "operator");
    assert_eq!(key["enabled"].as_bool(), Some(true));
    assert_eq!(key["datasource_ids"], json!([]));
    assert!(key["revoked_at"].is_null());
    let id = key["id"].as_str().expect("key id").to_string();

    // The list endpoint returns the same record — and neither the plaintext nor
    // the hash may travel with it.
    let (status, listed) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    assert_eq!(status.as_u16(), 200, "envelope: {listed}");
    let ids = key_ids(&listed);
    assert_eq!(
        ids,
        vec![id.clone()],
        "a fresh tenant lists exactly this key"
    );
    let wire = listed.to_string();
    assert!(
        !wire.contains(raw),
        "plaintext must never be readable again"
    );
    assert!(!wire.contains("key_hash"), "the hash is internal: {wire}");
    assert!(!wire.contains("raw_key"), "raw_key is create-only: {wire}");

    // Storage holds the digest, never the plaintext.
    let stored: String = sqlx::query_scalar("SELECT key_hash FROM api_keys WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .expect("key row should exist");
    assert_eq!(stored, hash_api_key(raw));
    let plaintext_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM api_keys WHERE id = $1 AND (key_hash = $2 OR name = $2)",
    )
    .bind(&id)
    .bind(raw)
    .fetch_one(&pool)
    .await
    .expect("count should run");
    assert_eq!(plaintext_rows, 0, "the plaintext must not be persisted");
}

/// §18.2 DoD: `viewer` lacks `settings:manage`, so every management verb is 403.
/// Authorization runs before storage, hence the lazy pool.
#[tokio::test]
async fn a_role_without_settings_manage_is_forbidden() {
    let harness = build_state(lazy_pool(), GrantStore::new());
    let bearer = token(&harness.auth, Role::Viewer);

    let (status, envelope) = post_json(
        &harness.app,
        KEYS_PATH,
        Some(&bearer),
        json!({ "name": "nope" }),
    )
    .await;
    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
    assert_eq!(envelope["message"], "forbidden");

    let (status, envelope) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    assert_eq!(status.as_u16(), 403, "list is admin-only too: {envelope}");

    let (status, envelope) =
        delete_json(&harness.app, "/api/v1/api-keys/whatever", Some(&bearer)).await;
    assert_eq!(status.as_u16(), 403, "revoke is admin-only too: {envelope}");
}

/// §18.2 role ceiling — **the reverse case for this batch**.
///
/// `operator` has no `settings:manage` in the §11 matrix, so it is granted
/// explicitly here: the request is then rejected by `ensure_role_ceiling`, not by
/// RBAC. `lazy_pool()` proves the ceiling runs before any storage access.
///
/// Reverse verification (must turn red if the rule is removed): make
/// `ensure_role_ceiling` return `Ok(())` unconditionally in
/// `platform-admin/src/handlers/api_keys.rs`. The request then falls through to
/// storage, so the status is no longer `403` — `500` with this lazy pool, `201`
/// against a real database — and the assertion below fails. (Same method
/// `docs/progress.md` §7.12 records for the unit-level check.)
#[tokio::test]
async fn an_operator_cannot_issue_a_key_above_its_own_role() {
    let mut table = GrantTable::new();
    table.insert(
        TEST_TENANT,
        Role::Operator,
        Grant::new(GrantKind::Operation, "settings:manage", true),
    );
    let grants = GrantStore::new();
    grants.replace(table);

    let harness = build_state(lazy_pool(), grants);
    let bearer = token(&harness.auth, Role::Operator);

    let (status, envelope) = post_json(
        &harness.app,
        KEYS_PATH,
        Some(&bearer),
        json!({ "name": "escalation", "role": "admin" }),
    )
    .await;
    assert_eq!(
        status.as_u16(),
        403,
        "operator must not mint an admin key: {envelope}"
    );
    assert_eq!(envelope["code"], 403);
    assert!(
        envelope["data"].is_null(),
        "a rejected create must not return a key: {envelope}"
    );
}

/// §18.2 body validation: `name` is required, trimmed and ≤ 64 chars; `role` is
/// one of the three words. All of these fail before storage (lazy pool).
///
/// Note: §18.2 explicitly **allows** duplicate names within a tenant, so a
/// repeated name is a `201` (see `create_accepts_duplicate_names_within_a_tenant`),
/// not a `400`.
#[tokio::test]
async fn invalid_create_bodies_are_400() {
    let harness = build_state(lazy_pool(), GrantStore::new());
    let bearer = token(&harness.auth, Role::Admin);

    let cases = [
        ("empty name", json!({ "name": "" })),
        ("whitespace-only name", json!({ "name": "   " })),
        ("name above 64 chars", json!({ "name": "x".repeat(65) })),
        ("unknown role", json!({ "name": "k", "role": "root" })),
    ];

    for (label, body) in cases {
        let (status, envelope) = post_json(&harness.app, KEYS_PATH, Some(&bearer), body).await;
        assert_eq!(status.as_u16(), 400, "{label} should be 400: {envelope}");
        assert_eq!(envelope["code"], 400, "{label}: {envelope}");
        assert!(envelope["data"].is_null(), "{label}: {envelope}");
    }
}

/// §18.2: names are not unique per tenant — a second key with the same name is
/// still a `201`. (The task brief suggested "duplicate name → 400"; the frozen
/// contract and the handler both say otherwise.)
#[tokio::test]
async fn create_accepts_duplicate_names_within_a_tenant() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-key-dup").await;
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let body = json!({ "name": "same-name" });
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (status, created) =
            post_json(&harness.app, KEYS_PATH, Some(&bearer), body.clone()).await;
        assert_eq!(status.as_u16(), 201, "envelope: {created}");
        ids.push(
            created["data"]["key"]["id"]
                .as_str()
                .expect("key id")
                .to_string(),
        );
    }
    assert_ne!(ids[0], ids[1], "duplicates are separate keys");

    let (_, listed) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    assert_eq!(key_ids(&listed).len(), 2);
}

/// §18.2: `datasource_ids` must all belong to the caller's tenant. A source owned
/// by tenant B is a `400` for a tenant-A admin — and no key is created.
#[tokio::test]
async fn datasource_ids_from_another_tenant_are_rejected() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant_a = fresh_tenant(&pool, "m10-key-ds-a").await;
    let tenant_b = fresh_tenant(&pool, "m10-key-ds-b").await;

    let foreign_ds = format!("ds-b-{}", uuid::Uuid::new_v4());
    DataSourceRepo::new(pool.clone())
        .save(&sample_source(&foreign_ds, &tenant_b))
        .await
        .expect("seed tenant-B data source");

    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant_a);

    let (status, envelope) = post_json(
        &harness.app,
        KEYS_PATH,
        Some(&bearer),
        json!({ "name": "cross-tenant", "datasource_ids": [foreign_ds.clone()] }),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "envelope: {envelope}");
    assert_eq!(envelope["code"], 400);
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains(&foreign_ds),
        "the message should name the offending source: {envelope}"
    );

    // Nothing was persisted.
    let (_, listed) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    assert!(key_ids(&listed).is_empty(), "no key for tenant A: {listed}");
}

/// §18.2: a key owned by another tenant is indistinguishable from an unknown one
/// — `DELETE` answers `404` and the other tenant's key stays enabled. The list
/// endpoint is scoped the same way (exact counts, no overlap).
#[tokio::test]
async fn revoking_another_tenants_key_is_404_and_the_key_survives() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant_a = fresh_tenant(&pool, "m10-key-xa").await;
    let tenant_b = fresh_tenant(&pool, "m10-key-xb").await;

    let repo = ApiKeyRepo::new(pool.clone());
    let b_key = repo
        .create(NewApiKey {
            tenant_id: tenant_b.clone(),
            name: "b-agent".into(),
            role: Role::Viewer,
            datasource_ids: Vec::new(),
            expires_at: None,
        })
        .await
        .expect("tenant-B key");

    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant_a);

    // Tenant A sees none of B's keys …
    let (status, listed) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    assert_eq!(status.as_u16(), 200);
    assert!(
        key_ids(&listed).is_empty(),
        "tenant A must not see B: {listed}"
    );

    // … and cannot revoke one, even with a valid id.
    let (status, envelope) = delete_json(
        &harness.app,
        &format!("{KEYS_PATH}/{}", b_key.key.id),
        Some(&bearer),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "cross-tenant revoke: {envelope}");
    assert_eq!(envelope["code"], 404);

    let b_keys = repo.list_by_tenant(&tenant_b).await.expect("list B");
    assert_eq!(b_keys.len(), 1, "B still owns exactly one key");
    assert!(b_keys[0].enabled, "a rejected revoke must not disable it");
    assert!(b_keys[0].revoked_at.is_none());
}

/// §18.2: `DELETE` is `204` and revocation is reflected immediately. The key row
/// stays listed (the UI renders it as revoked), so the assertion is on
/// `enabled = false` + `revoked_at`, not on the row disappearing.
#[tokio::test]
async fn revoking_an_own_key_is_204_and_flips_it_to_disabled() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-key-revoke").await;
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, created) = post_json(
        &harness.app,
        KEYS_PATH,
        Some(&bearer),
        json!({ "name": "to-revoke" }),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "envelope: {created}");
    let id = created["data"]["key"]["id"]
        .as_str()
        .expect("key id")
        .to_string();

    let (status, body) =
        delete_json(&harness.app, &format!("{KEYS_PATH}/{id}"), Some(&bearer)).await;
    assert_eq!(status.as_u16(), 204, "body: {body}");

    let (_, listed) = get_json(&harness.app, KEYS_PATH, Some(&bearer)).await;
    let items = listed["data"].as_array().expect("list payload");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"].as_str(), Some(id.as_str()));
    assert_eq!(items[0]["enabled"].as_bool(), Some(false));
    assert!(
        !items[0]["revoked_at"].is_null(),
        "revoked_at is stamped: {listed}"
    );
}

/// A minimal enabled Postgres source owned by `tenant`.
fn sample_source(id: &str, tenant: &str) -> DataSourceRecord {
    DataSourceRecord {
        id: id.into(),
        tenant_id: tenant.into(),
        name: "foreign-ds".into(),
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
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        tags: Vec::new(),
    }
}
