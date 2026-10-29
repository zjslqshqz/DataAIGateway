//! HTTP regression for D1 dashboard statistics (interfaces §33).
//!
//! Real router + real PostgreSQL, skipped when `TEST_DATABASE_URL` is unset.
//! Each test builds its **own tenant**, so absolute numbers are safe: nothing
//! else can write rows into it.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration, Utc};
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, TenantRepo};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, live_pool, TEST_TENANT};

async fn call(app: &Router, bearer: &str, path: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::empty())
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
        tenants
            .create(NewTenant::new(id, id))
            .await
            .expect("create tenant");
    }
}

/// Insert one audit row `days_ago` days back, with an optional duration.
async fn seed(pool: &PgPool, tenant: &str, status: &str, duration_ms: Option<i64>, days_ago: i64) {
    sqlx::query(
        "INSERT INTO audit_logs (tenant_id, tool_name, status, duration_ms, created_at) \
         VALUES ($1, 'execute_query', $2, $3, NOW() - ($4 || ' days')::interval)",
    )
    .bind(tenant)
    .bind(status)
    .bind(duration_ms)
    .bind(days_ago.to_string())
    .execute(pool)
    .await
    .expect("seed audit row");
}

#[tokio::test]
async fn dashboard_summary_fills_missing_days() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());

    // Own tenant: no other suite can add rows to it.
    let tenant = format!("d1-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    ensure_tenant(&pool, &tenant).await;
    let bearer = harness
        .auth
        .issue_token("u-d1", &tenant, Role::Admin, Vec::new())
        .expect("token");

    // Today: three calls, one failed, one without a latency sample.
    seed(&pool, &tenant, "ok", Some(10), 0).await;
    seed(&pool, &tenant, "ok", Some(20), 0).await;
    seed(&pool, &tenant, "error", None, 0).await;
    // Two days ago: two clean calls.
    seed(&pool, &tenant, "ok", Some(30), 2).await;
    seed(&pool, &tenant, "ok", Some(40), 2).await;
    // Outside the 7-day window: must not be counted.
    for _ in 0..5 {
        seed(&pool, &tenant, "ok", Some(999), 10).await;
    }

    let (status, body) = call(&harness.app, &bearer, "/api/v1/dashboard/summary?days=7").await;
    assert_eq!(status, StatusCode::OK, "summary: {body}");

    let data = &body["data"];
    assert_eq!(data["days"], 7);
    assert_eq!(data["total_calls"], 5, "window only: {data}");
    assert_eq!(data["failed_calls"], 1);
    assert_eq!(data["today_calls"], 3, "today counts every status");
    // (10 + 20 + 30 + 40) / 4 samples — the NULL row must not dilute it.
    assert_eq!(data["avg_duration_ms"], 25);

    let by_day = data["by_day"].as_array().expect("by_day array");
    assert_eq!(by_day.len(), 7, "missing days are filled: {data}");
    let today = Utc::now().date_naive();
    let mut expected = Vec::new();
    for offset in (0..7).rev() {
        expected.push((today - Duration::days(offset)).to_string());
    }
    let dates: Vec<&str> = by_day
        .iter()
        .map(|day| day["date"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(dates, expected, "ascending, ending today");

    let two_days_ago = &by_day[4];
    assert_eq!(
        two_days_ago["date"],
        (today - Duration::days(2)).to_string()
    );
    assert_eq!(two_days_ago["calls"], 2);
    assert_eq!(two_days_ago["avg_duration_ms"], 35);
    let empty_day = &by_day[5];
    assert_eq!(empty_day["calls"], 0, "gap days are zero: {empty_day}");
    assert_eq!(empty_day["avg_duration_ms"], 0);

    TenantRepo::new(pool.clone())
        .delete_cascade(&tenant)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn dashboard_summary_is_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool, TEST_TENANT).await;
    let harness = build_state(pool.clone(), GrantStore::new());

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let mine = format!("d1-mine-{suffix}");
    let other = format!("d1-other-{suffix}");
    ensure_tenant(&pool, &mine).await;
    ensure_tenant(&pool, &other).await;
    let bearer = harness
        .auth
        .issue_token("u-d1", &mine, Role::Admin, Vec::new())
        .expect("token");

    seed(&pool, &mine, "ok", Some(10), 0).await;
    for _ in 0..100 {
        seed(&pool, &other, "ok", Some(1), 0).await;
    }

    let (status, body) = call(&harness.app, &bearer, "/api/v1/dashboard/summary?days=7").await;
    assert_eq!(status, StatusCode::OK, "summary: {body}");
    assert_eq!(
        body["data"]["total_calls"], 1,
        "another tenant's traffic must not appear: {body}"
    );

    for tenant in [&mine, &other] {
        TenantRepo::new(pool.clone())
            .delete_cascade(tenant)
            .await
            .expect("cleanup");
    }
}

#[tokio::test]
async fn dashboard_summary_rejects_out_of_range_days() {
    let harness = build_state(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://x:x@127.0.0.1:1/x")
            .expect("lazy pool"),
        GrantStore::new(),
    );
    let bearer = support::token(&harness.auth, Role::Admin);

    for query in ["?days=0", "?days=91"] {
        let (status, body) = call(
            &harness.app,
            &bearer,
            &format!("/api/v1/dashboard/summary{query}"),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{query} must be rejected: {body}"
        );
    }
}
