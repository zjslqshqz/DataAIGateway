//! HTTP regression for E2 slice 2 — the platform cross-tenant overview (§29).
//!
//! Real router + real PostgreSQL, skipped when `TEST_DATABASE_URL` is unset like
//! every other storage-backed suite. Tenants are created per run with a unique
//! id, so the suite stays order-independent on a shared database.
//!
//! The suite is also the §29.3 boundary: it asserts the **field whitelist**
//! verbatim, so widening the cross-tenant surface cannot pass review silently.

mod support;

use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration, Utc};
use platform_core::Role;
use platform_storage::{AdminChangeRepo, NewAdminChange, NewTenant, TenantRepo};
use serde_json::Value;
use sqlx::PgPool;

use support::{build_state, get_json, lazy_pool, live_pool, post_json, token, TEST_TENANT};

const PATH: &str = "/api/v1/platform/tenants/overview";

fn run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock should be after the epoch")
        .as_nanos();
    format!("e2s2-{nanos}")
}

async fn overview(app: &Router, bearer: &str, query: &str) -> (StatusCode, Value) {
    get_json(app, &format!("{PATH}{query}"), Some(bearer)).await
}

/// Create `id` and give it `datasources` sources, `users` users, one API key
/// and one external MCP target. Names derive from `id`, so nothing collides
/// across runs.
async fn seed_tenant(pool: &PgPool, id: &str, datasources: i64, users: i64) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(id).await.expect("tenant lookup").is_none() {
        tenants
            .create(NewTenant::new(id, format!("Overview {id}")))
            .await
            .expect("tenant should create");
    }

    for n in 0..datasources {
        sqlx::query(
            "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
             VALUES ($1, $2, $3, 'sqlite', '{}'::jsonb, '{}'::jsonb)",
        )
        .bind(format!("{id}-ds-{n}"))
        .bind(id)
        .bind(format!("source {n}"))
        .execute(pool)
        .await
        .expect("datasource should insert");
    }

    for n in 0..users {
        sqlx::query(
            "INSERT INTO users (id, tenant_id, username, password_hash, role) \
             VALUES ($1, $2, $3, 'x', 'viewer')",
        )
        .bind(format!("{id}-u-{n}"))
        .bind(id)
        .bind(format!("user{n}"))
        .execute(pool)
        .await
        .expect("user should insert");
    }

    sqlx::query("INSERT INTO api_keys (id, tenant_id, name, key_hash) VALUES ($1, $2, $3, $4)")
        .bind(format!("{id}-key"))
        .bind(id)
        .bind("overview key")
        .bind(format!("hash-{id}"))
        .execute(pool)
        .await
        .expect("api key should insert");

    sqlx::query(
        "INSERT INTO external_mcp_targets (id, tenant_id, name, url, transport) \
         VALUES ($1, $2, $3, 'https://example.invalid/mcp', 'http')",
    )
    .bind(format!("{id}-target"))
    .bind(id)
    .bind(format!("federated-{id}"))
    .execute(pool)
    .await
    .expect("external target should insert");
}

async fn seed_usage(pool: &PgPool, id: &str, day: chrono::NaiveDate, calls: i64) {
    sqlx::query(
        "INSERT INTO tool_usage_daily (tenant_id, datasource_id, tool_name, \"day\", \"count\") \
         VALUES ($1, $2, 'execute_query', $3, $4) \
         ON CONFLICT (tenant_id, datasource_id, tool_name, \"day\") \
         DO UPDATE SET \"count\" = EXCLUDED.\"count\"",
    )
    .bind(id)
    .bind(format!("{id}-ds-0"))
    .bind(day)
    .bind(calls)
    .execute(pool)
    .await
    .expect("usage row should insert");
}

fn row_for<'a>(body: &'a Value, tenant: &str) -> &'a Value {
    body["data"]["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|item| item["tenant_id"] == tenant)
        .unwrap_or_else(|| panic!("tenant {tenant} missing from overview: {body}"))
}

#[tokio::test]
async fn overview_counts_each_tenant() {
    let Some(pool) = live_pool().await else {
        eprintln!("TEST_DATABASE_URL unset — skipping overview_counts_each_tenant");
        return;
    };
    let harness = build_state(pool.clone(), Default::default());
    let bearer = token(&harness.auth, Role::Admin);

    let run = run_id();
    let (alpha, beta) = (format!("{run}-a"), format!("{run}-b"));
    seed_tenant(&pool, &alpha, 2, 3).await;
    seed_tenant(&pool, &beta, 1, 0).await;

    let today = Utc::now().date_naive();
    seed_usage(&pool, &alpha, today, 10).await;
    seed_usage(&pool, &alpha, today - Duration::days(2), 5).await;
    // Outside the 7-day window: must not be counted.
    seed_usage(&pool, &alpha, today - Duration::days(30), 999).await;
    // A denied call lives in audit_logs, not in the quota counter (§24.2), so it
    // must not move `usage.calls` either.
    sqlx::query(
        "INSERT INTO audit_logs (tenant_id, tool_name, status, result_rows) \
         VALUES ($1, 'execute_query', 'denied', 99)",
    )
    .bind(&alpha)
    .execute(&pool)
    .await
    .expect("audit row should insert");

    AdminChangeRepo::new(pool.clone())
        .record(
            &NewAdminChange::new(&alpha, "admin", "user.role")
                .with_actor(Some("seed-user".to_string())),
        )
        .await
        .expect("admin change should record");

    let (status, body) = overview(&harness.app, &bearer, "?days=7&page_size=100").await;
    assert_eq!(status, StatusCode::OK, "overview should succeed: {body}");

    let alpha_row = row_for(&body, &alpha);
    assert_eq!(alpha_row["datasources"], 2);
    assert_eq!(alpha_row["users"], 3);
    assert_eq!(alpha_row["api_keys"], 1);
    assert_eq!(alpha_row["mcp_targets"], 1);
    assert_eq!(alpha_row["usage"]["calls"], 15, "window + source of truth");
    assert!(
        alpha_row["last_admin_change_at"].is_string(),
        "seeded admin change should surface: {alpha_row}"
    );

    let beta_row = row_for(&body, &beta);
    assert_eq!(beta_row["datasources"], 1);
    assert_eq!(beta_row["users"], 0);
    assert_eq!(beta_row["usage"]["calls"], 0);
    assert!(
        beta_row["last_admin_change_at"].is_null(),
        "no admin change recorded for {beta}"
    );

    for tenant in [&alpha, &beta] {
        TenantRepo::new(pool.clone())
            .delete_cascade(tenant)
            .await
            .expect("cleanup should succeed");
    }
}

#[tokio::test]
async fn overview_exposes_only_allowlisted_fields() {
    let Some(pool) = live_pool().await else {
        eprintln!("TEST_DATABASE_URL unset — skipping overview_exposes_only_allowlisted_fields");
        return;
    };
    let harness = build_state(pool.clone(), Default::default());
    let bearer = token(&harness.auth, Role::Admin);

    let (status, body) = overview(&harness.app, &bearer, "?page_size=1").await;
    assert_eq!(status, StatusCode::OK, "overview should succeed: {body}");

    let data = body["data"].as_object().expect("data object");
    let mut keys: Vec<&str> = data.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["days", "from", "items", "page", "page_size", "to", "total"],
        "§29.2 envelope: paging four + window"
    );

    let item = body["data"]["items"]
        .as_array()
        .expect("items array")
        .first()
        .expect("at least the default tenant");
    let mut item_keys: Vec<&str> = item
        .as_object()
        .expect("item object")
        .keys()
        .map(String::as_str)
        .collect();
    item_keys.sort_unstable();
    assert_eq!(
        item_keys,
        vec![
            "api_keys",
            "created_at",
            "datasources",
            "last_admin_change_at",
            "mcp_targets",
            "name",
            "tenant_id",
            "usage",
            "users",
        ],
        "§29.3 boundary: counts only, no resource detail"
    );

    let usage = item["usage"].as_object().expect("usage object");
    assert_eq!(usage.len(), 1, "usage carries calls only: {usage:?}");
}

#[tokio::test]
async fn overview_requires_default_tenant() {
    // No storage access on either rejected path, so a lazy pool is enough.
    let harness = build_state(lazy_pool(), Default::default());

    let other = harness
        .auth
        .issue_token("u-other", "tenant-b", Role::Admin, Vec::new())
        .expect("token should sign");
    let (status, body) = overview(&harness.app, &other, "").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an admin of another tenant must not read the platform view: {body}"
    );

    let viewer = token(&harness.auth, Role::Viewer);
    let (status, body) = overview(&harness.app, &viewer, "").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "viewer lacks tenant:manage: {body}"
    );
}

#[tokio::test]
async fn overview_rejects_out_of_range_days() {
    let harness = build_state(lazy_pool(), Default::default());
    let bearer = token(&harness.auth, Role::Admin);

    for query in ["?days=0", "?days=91"] {
        let (status, body) = overview(&harness.app, &bearer, query).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{query} must be rejected: {body}"
        );
    }
}

#[tokio::test]
async fn overview_is_audited() {
    let Some(pool) = live_pool().await else {
        eprintln!("TEST_DATABASE_URL unset — skipping overview_is_audited");
        return;
    };
    let harness = build_state(pool.clone(), Default::default());
    let bearer = token(&harness.auth, Role::Admin);

    let before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM admin_changes \
         WHERE tenant_id = $1 AND action = 'platform.tenant_overview'",
    )
    .bind(TEST_TENANT)
    .fetch_one(&pool)
    .await
    .expect("count before");

    let (status, body) = overview(&harness.app, &bearer, "?days=3").await;
    assert_eq!(status, StatusCode::OK, "overview should succeed: {body}");

    let (id, reversible, after): (i64, bool, Value) = sqlx::query_as(
        "SELECT id, reversible, after FROM admin_changes \
         WHERE tenant_id = $1 AND action = 'platform.tenant_overview' \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(TEST_TENANT)
    .fetch_one(&pool)
    .await
    .expect("read-back row");

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM admin_changes \
         WHERE tenant_id = $1 AND action = 'platform.tenant_overview'",
    )
    .bind(TEST_TENANT)
    .fetch_one(&pool)
    .await
    .expect("count after");
    assert_eq!(total, before + 1, "every successful read records one row");
    assert!(!reversible, "reads are not rollback-able (§29.4)");
    assert_eq!(after["days"], 3, "the window is part of the record");
    assert_eq!(after["scope"], "all");

    let path = format!("/api/v1/admin-changes/{id}/rollback");
    let (status, body) = post_json(&harness.app, &path, Some(&bearer), Value::Null).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "rollback of a read must be refused: {body}"
    );
}
