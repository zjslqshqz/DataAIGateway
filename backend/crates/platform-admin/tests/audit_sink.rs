//! Integration test: the SQL-backed audit sink actually persists records.
//!
//! Skipped (early return) unless `TEST_DATABASE_URL` is set, matching the
//! convention in `platform-storage/tests/repos.rs`, so `cargo test` stays green
//! without a database. No `DATABASE_URL` fallback — point it at a scratch DB,
//! never the dev database.

use platform_admin::StorageAuditSink;
use platform_gateway::{status, AuditRecord, AuditSink};
use platform_storage::{migrator, AuditQuery, AuditRepo};
use sqlx::PgPool;

async fn setup() -> Option<PgPool> {
    // `TEST_DATABASE_URL` only — see the module docs.
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    migrator().run(&pool).await.ok()?;
    Some(pool)
}

#[tokio::test]
async fn persists_a_record_that_can_be_queried_back() {
    let Some(pool) = setup().await else { return };
    let repo = AuditRepo::new(pool);
    let sink = StorageAuditSink::new(repo.clone());

    // A fresh tenant id keeps the assertion independent of pre-existing rows.
    let tenant = uuid::Uuid::new_v4().to_string();
    let record = AuditRecord::new(tenant.clone(), Some("u-1".into()), "prod-pg_list_tables")
        .with_datasource("prod-pg")
        .with_params(serde_json::json!({ "schema": "public" }))
        .with_outcome(7, Some(3), status::OK);

    sink.record(record)
        .await
        .expect("audit write should succeed");

    let page = repo
        .query(&AuditQuery::for_tenant(tenant.clone()))
        .await
        .expect("query should succeed");
    assert_eq!(page.total, 1);

    let row = &page.items[0];
    assert_eq!(row.tenant_id, tenant);
    assert_eq!(row.user_id.as_deref(), Some("u-1"));
    assert_eq!(row.tool_name, "prod-pg_list_tables");
    assert_eq!(row.datasource_id.as_deref(), Some("prod-pg"));
    assert_eq!(row.params, Some(serde_json::json!({ "schema": "public" })));
    assert_eq!(row.result_rows, Some(3));
    assert_eq!(row.duration_ms, Some(7));
    assert_eq!(row.status, status::OK);
    assert!(row.error_reason.is_none(), "ok rows never carry a reason");

    // A failed record keeps its reason through the sink (interfaces §19.4 #2).
    let failed = AuditRecord::new(tenant.clone(), Some("u-1".into()), "prod-pg_list_tables")
        .with_datasource("prod-pg")
        .with_outcome(3, None, status::ERROR)
        .with_error_reason("backend refused the call");
    sink.record(failed)
        .await
        .expect("audit write should succeed");

    let page = repo
        .query(&AuditQuery::for_tenant(tenant.clone()))
        .await
        .expect("query should succeed");
    let failed_row = page
        .items
        .iter()
        .find(|item| item.status == status::ERROR)
        .expect("failed row persisted");
    assert_eq!(
        failed_row.error_reason.as_deref(),
        Some("backend refused the call")
    );
}
