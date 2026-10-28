//! §18.3 DoD reverse case: target name uniqueness is a **global** property that
//! only the database can enforce.
//!
//! The admin handler pre-checks `name` to return a friendly 409, but that check
//! is a read-then-write: two concurrent creates (same tenant or different ones)
//! can both pass it. What actually keeps `<target>_<tool>` unambiguous is
//! `uq_external_targets_name` from `migrations/009_external_target_name_unique.sql`,
//! with `ExternalTargetRepo::save` mapping the unique violation to `Conflict`.
//!
//! **Reverse verification**: drop the index (`DROP INDEX uq_external_targets_name`)
//! and both saves succeed, so `winners` becomes 2 and this test fails.
//!
//! Skipped (early return) unless `TEST_DATABASE_URL` points at a scratch
//! PostgreSQL 16, matching `tests/repos.rs`.

use platform_core::PlatformError;
use platform_storage::{
    migrator, ExternalTargetRepo, ExternalTransport, NewExternalTarget, NewTenant, TenantRepo,
};
use sqlx::PgPool;

async fn setup() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    migrator().run(&pool).await.ok()?;
    Some(pool)
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn target(id: &str, tenant: &str, name: &str) -> NewExternalTarget {
    NewExternalTarget {
        id: id.to_string(),
        tenant_id: tenant.to_string(),
        name: name.to_string(),
        url: "http://127.0.0.1:1/mcp".to_string(),
        transport: ExternalTransport::Http,
        auth_ref: None,
        enabled: true,
    }
}

async fn rows_named(pool: &PgPool, name: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM external_mcp_targets WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("count rows by name")
}

/// Two tenants race for the same name: exactly one wins, the other gets 409,
/// and the table ends up with one row.
#[tokio::test]
async fn concurrent_same_name_across_tenants_has_exactly_one_winner() {
    let Some(pool) = setup().await else {
        eprintln!("skipped: set TEST_DATABASE_URL to run this test");
        return;
    };
    let tenants = TenantRepo::new(pool.clone());
    let a = tenants
        .create(NewTenant::new(uid(), format!("uniq-a-{}", uid())))
        .await
        .expect("tenant a");
    let b = tenants
        .create(NewTenant::new(uid(), format!("uniq-b-{}", uid())))
        .await
        .expect("tenant b");

    let repo = ExternalTargetRepo::new(pool.clone());
    let name = format!("dup-{}", uid());

    // Bound first so the futures can borrow them; both are polled
    // concurrently on one runtime, so the two INSERTs genuinely overlap
    // instead of running back to back.
    let from_a = target(&uid(), &a.id, &name);
    let from_b = target(&uid(), &b.id, &name);
    let (first, second) = tokio::join!(repo.save(&from_a), repo.save(&from_b));

    let results = [&first, &second];
    let winners = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(
        winners, 1,
        "the unique index must let exactly one tenant own the name; first={first:?} second={second:?}"
    );

    let conflicts = results
        .iter()
        .filter(|r| matches!(r, Err(PlatformError::Conflict(_))))
        .count();
    assert_eq!(
        conflicts, 1,
        "the loser must surface a 409 Conflict, not a 500: first={first:?} second={second:?}"
    );

    assert_eq!(rows_named(&pool, &name).await, 1, "one row, one name");
}

/// Uniqueness is global, not per tenant: a second tenant cannot reuse a name
/// even when nothing races it.
#[tokio::test]
async fn name_is_unique_across_tenants_not_per_tenant() {
    let Some(pool) = setup().await else {
        eprintln!("skipped: set TEST_DATABASE_URL to run this test");
        return;
    };
    let tenants = TenantRepo::new(pool.clone());
    let a = tenants
        .create(NewTenant::new(uid(), format!("uniq-own-{}", uid())))
        .await
        .expect("tenant a");
    let b = tenants
        .create(NewTenant::new(uid(), format!("uniq-other-{}", uid())))
        .await
        .expect("tenant b");

    let repo = ExternalTargetRepo::new(pool.clone());
    let name = format!("shared-{}", uid());

    repo.save(&target(&uid(), &a.id, &name))
        .await
        .expect("first tenant may claim the name");

    let rejected = repo.save(&target(&uid(), &b.id, &name)).await;
    assert!(
        matches!(rejected, Err(PlatformError::Conflict(_))),
        "another tenant must not reuse the name: {rejected:?}"
    );
    assert_eq!(rows_named(&pool, &name).await, 1);
}
