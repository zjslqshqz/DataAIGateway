//! §51 TOTP storage against a real PostgreSQL instance.
//!
//! Skipped (early return) unless `TEST_DATABASE_URL` is set; tests create their
//! own tenant rows and clean them up.

use platform_core::Role;
use platform_storage::{migrator, NewTenant, NewUser, TenantRepo, UserRepo};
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

async fn tenant_and_user(pool: &PgPool) -> (String, platform_storage::User) {
    let tenant_id = format!("totp-{}", &uid()[..8]);
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(&tenant_id, "TOTP"))
        .await
        .expect("create tenant");
    let user = UserRepo::new(pool.clone())
        .create(NewUser::new(uid(), &tenant_id, uid(), "hash", Role::Viewer))
        .await
        .expect("create user");
    (tenant_id, user)
}

async fn enable(repo: &UserRepo, tenant_id: &str, user_id: &str) {
    assert!(repo
        .set_totp_pending(tenant_id, user_id, r#"{"type":"encrypted"}"#)
        .await
        .unwrap());
    assert!(repo.activate_totp(tenant_id, user_id).await.unwrap());
}

#[tokio::test]
async fn setup_activate_status_roundtrip() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = UserRepo::new(pool.clone());
    let (tenant, user) = tenant_and_user(&pool).await;

    let status = repo.totp_status(&tenant, &user.id).await.unwrap().unwrap();
    assert!(!status.enabled);
    assert!(!status.pending);

    assert!(repo
        .set_totp_pending(&tenant, &user.id, r#"{"type":"encrypted","v":1}"#)
        .await
        .unwrap());
    let status = repo.totp_status(&tenant, &user.id).await.unwrap().unwrap();
    assert!(!status.enabled);
    assert!(status.pending);
    let secret = repo
        .get_totp_secret(&tenant, &user.id)
        .await
        .unwrap()
        .expect("pending secret");
    assert!(!secret.enabled);

    assert!(repo.activate_totp(&tenant, &user.id).await.unwrap());
    let status = repo.totp_status(&tenant, &user.id).await.unwrap().unwrap();
    assert!(status.enabled);
    assert!(!status.pending);
    // The public user row exposes the flag but never the secret.
    let stored = repo.get(&user.id).await.unwrap().unwrap();
    assert!(stored.totp_enabled);

    assert!(repo.clear_totp(&tenant, &user.id, false).await.unwrap());
    let status = repo.totp_status(&tenant, &user.id).await.unwrap().unwrap();
    assert!(!status.enabled);
    assert!(repo
        .get_totp_secret(&tenant, &user.id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn expired_pending_cannot_activate_and_enabled_refuses_setup() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = UserRepo::new(pool.clone());
    let (tenant, user) = tenant_and_user(&pool).await;

    assert!(repo
        .set_totp_pending(&tenant, &user.id, r#"{"type":"encrypted"}"#)
        .await
        .unwrap());
    sqlx::query(
        "UPDATE users SET totp_pending_at = NOW() - INTERVAL '11 minutes' \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant)
    .bind(&user.id)
    .execute(&pool)
    .await
    .unwrap();
    let status = repo.totp_status(&tenant, &user.id).await.unwrap().unwrap();
    assert!(!status.pending);
    assert!(!repo.activate_totp(&tenant, &user.id).await.unwrap());

    enable(&repo, &tenant, &user.id).await;
    assert!(
        !repo
            .set_totp_pending(&tenant, &user.id, r#"{"type":"encrypted","v":2}"#)
            .await
            .unwrap(),
        "an enabled user must not be re-provisioned silently"
    );
}

#[tokio::test]
async fn consume_step_is_monotonic_and_tenant_scoped() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = UserRepo::new(pool.clone());
    let (tenant, user) = tenant_and_user(&pool).await;
    enable(&repo, &tenant, &user.id).await;

    assert!(repo
        .consume_totp_step(&tenant, &user.id, 100)
        .await
        .unwrap());
    assert!(
        !repo
            .consume_totp_step(&tenant, &user.id, 100)
            .await
            .unwrap(),
        "same step must not be reusable"
    );
    assert!(
        !repo.consume_totp_step(&tenant, &user.id, 99).await.unwrap(),
        "older steps must be rejected"
    );
    assert!(repo
        .consume_totp_step(&tenant, &user.id, 101)
        .await
        .unwrap());
    assert!(
        !repo
            .consume_totp_step("someone-else", &user.id, 102)
            .await
            .unwrap(),
        "cross-tenant consume must be a no-op"
    );
}

#[tokio::test]
async fn concurrent_consume_allows_exactly_one() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = UserRepo::new(pool.clone());
    let (tenant, user) = tenant_and_user(&pool).await;
    enable(&repo, &tenant, &user.id).await;

    let a = repo.clone();
    let b = repo.clone();
    let (ta, tb) = (tenant.clone(), tenant.clone());
    let (ia, ib) = (user.id.clone(), user.id.clone());
    let (first, second) = tokio::join!(
        a.consume_totp_step(&ta, &ia, 200),
        b.consume_totp_step(&tb, &ib, 200)
    );
    let winners = [first.unwrap(), second.unwrap()]
        .into_iter()
        .filter(|won| *won)
        .count();
    assert_eq!(winners, 1, "exactly one concurrent login may win");
}

#[tokio::test]
async fn clear_totp_bumps_version_only_when_asked() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = UserRepo::new(pool.clone());
    let (tenant, user) = tenant_and_user(&pool).await;
    enable(&repo, &tenant, &user.id).await;

    assert!(repo.clear_totp(&tenant, &user.id, false).await.unwrap());
    let after_user_disable = repo.get(&user.id).await.unwrap().unwrap();
    assert_eq!(after_user_disable.token_version, user.token_version);

    enable(&repo, &tenant, &user.id).await;
    assert!(repo.clear_totp(&tenant, &user.id, true).await.unwrap());
    let after_admin_reset = repo.get(&user.id).await.unwrap().unwrap();
    assert_eq!(after_admin_reset.token_version, user.token_version + 1);
    assert!(!after_admin_reset.totp_enabled);
}
