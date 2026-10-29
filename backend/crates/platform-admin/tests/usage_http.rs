//! HTTP regression for E3 usage visibility (interfaces §24).
//!
//! Real router + real PostgreSQL. Returns early when `TEST_DATABASE_URL` is unset.
//! Every assertion is delta-based or keyed by a per-run unique name, so the
//! suite stays order-independent on a shared database.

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

use support::{build_state, live_pool, token, TEST_TENANT};

async fn usage(app: &Router, bearer: &str, query: &str) -> Value {
    let path = format!("/api/v1/usage{query}");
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
    assert_eq!(response.status(), StatusCode::OK, "usage request");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should collect");
    serde_json::from_slice(&bytes).expect("json envelope")
}

fn calls_of(list: &Value, name: &str) -> Option<u64> {
    list.as_array()?
        .iter()
        .find(|item| item["name"] == name)
        .and_then(|item| item["calls"].as_u64())
}

async fn ensure_tenant(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
}

async fn seed(
    pool: &PgPool,
    tenant: &str,
    source: &str,
    tool: &str,
    day: chrono::NaiveDate,
    n: i64,
) {
    sqlx::query(
        "INSERT INTO tool_usage_daily (tenant_id, datasource_id, tool_name, \"day\", \"count\") \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (tenant_id, datasource_id, tool_name, \"day\") \
         DO UPDATE SET \"count\" = EXCLUDED.\"count\"",
    )
    .bind(tenant)
    .bind(source)
    .bind(tool)
    .bind(day)
    .bind(n)
    .execute(pool)
    .await
    .expect("seed usage row");
}

#[tokio::test]
async fn usage_summary_aggregates_by_day_tool_and_datasource() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let source_a = format!("ds-a-{suffix}");
    let tool_a = format!("tool-a-{suffix}");
    let tool_b = format!("tool-b-{suffix}");

    // Far-past unique days keep this test independent of rows other suites seed
    // for today / yesterday inside the same tenant.
    let day_one = Utc::now().date_naive() - Duration::days(40);
    let day_two = day_one + Duration::days(1);

    let baseline = usage(&harness.app, &admin, "?days=90").await;
    let baseline_total = baseline["data"]["total"].as_u64().unwrap_or(0);
    let baseline_day_one = calls_of(&baseline["data"]["by_day"], &day_one.to_string()).unwrap_or(0);
    let baseline_day_two = calls_of(&baseline["data"]["by_day"], &day_two.to_string()).unwrap_or(0);

    seed(&pool, TEST_TENANT, &source_a, &tool_a, day_one, 3).await;
    seed(&pool, TEST_TENANT, &source_a, &tool_b, day_one, 1).await;
    seed(&pool, TEST_TENANT, &source_a, &tool_a, day_two, 2).await;

    let envelope = usage(&harness.app, &admin, "?days=90").await;
    let data = &envelope["data"];
    assert_eq!(data["days"], 90, "{data}");
    assert_eq!(
        data["total"].as_u64(),
        Some(baseline_total + 6),
        "delta over the baseline: {data}"
    );

    let by_day = &data["by_day"];
    assert_eq!(
        calls_of(by_day, &day_one.to_string()),
        Some(baseline_day_one + 4),
        "{data}"
    );
    assert_eq!(
        calls_of(by_day, &day_two.to_string()),
        Some(baseline_day_two + 2),
        "{data}"
    );
    // by_day is ascending.
    let days: Vec<&str> = by_day
        .as_array()
        .expect("by_day")
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect();
    let mut sorted = days.clone();
    sorted.sort_unstable();
    assert_eq!(days, sorted, "by_day must be ascending: {data}");

    assert_eq!(calls_of(&data["by_tool"], &tool_a), Some(5), "{data}");
    assert_eq!(calls_of(&data["by_tool"], &tool_b), Some(1), "{data}");
    assert_eq!(
        calls_of(&data["by_datasource"], &source_a),
        Some(6),
        "{data}"
    );
}

#[tokio::test]
async fn usage_summary_is_tenant_scoped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let other_tenant = format!("usage-other-{suffix}");
    let tool = format!("scope-{suffix}");
    let today = Utc::now().date_naive();

    let baseline = usage(&harness.app, &admin, "?days=7").await;
    let baseline_total = baseline["data"]["total"].as_u64().unwrap_or(0);

    seed(&pool, TEST_TENANT, "ds-scope", &tool, today, 2).await;
    // A far larger count in another tenant must never leak into this response.
    seed(&pool, &other_tenant, "ds-scope", &tool, today, 100).await;

    let envelope = usage(&harness.app, &admin, "?days=7").await;
    let data = &envelope["data"];
    assert_eq!(
        data["total"].as_u64(),
        Some(baseline_total + 2),
        "cross-tenant rows must not be counted: {data}"
    );
    assert_eq!(calls_of(&data["by_tool"], &tool), Some(2), "{data}");
}

#[tokio::test]
async fn usage_rejects_out_of_range_days() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    for query in ["?days=0", "?days=91"] {
        let path = format!("/api/v1/usage{query}");
        let request = axum::http::Request::builder()
            .method("GET")
            .uri(path)
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .expect("request should build");
        let response = harness
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn usage_defaults_to_seven_days() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state(pool, GrantStore::new());
    let admin = token(&harness.auth, Role::Admin);

    let envelope = usage(&harness.app, &admin, "").await;
    let data = &envelope["data"];
    assert_eq!(data["days"], 7, "{data}");
    let from = data["from"].as_str().expect("from");
    let to = data["to"].as_str().expect("to");
    let from = chrono::NaiveDate::parse_from_str(from, "%Y-%m-%d").expect("from date");
    let to = chrono::NaiveDate::parse_from_str(to, "%Y-%m-%d").expect("to date");
    assert_eq!(
        to - from,
        Duration::days(6),
        "window is days-1 wide: {data}"
    );
}
