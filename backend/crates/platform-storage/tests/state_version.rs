//! 运行时状态版本（dev-plan-v5 §4.1）在真 PG 上的行为。
//!
//! 与 `repos.rs` 同一约定：未设置 `TEST_DATABASE_URL` 直接跳过（**故意没有**
//! `DATABASE_URL` 回退，避免写进开发库）；CI 的 `db-tests` 会真跑。
//!
//! 覆盖的是「写路径一定 bump 版本」这条不变量 —— 跨副本收敛的整套机制都建立在
//! 它之上：漏掉一次 bump，就是另一副本永远陈旧。

use platform_core::{Grant, GrantKind, Role, ToolPolicy};
use platform_storage::{
    migrator, NewToolPolicy, RoleGrantRepo, Storage, ToolPolicyRepo, KEY_ROLE_GRANTS,
    KEY_TOOL_POLICIES,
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

#[tokio::test]
async fn policy_upsert_and_delete_bump_the_version() {
    let Some(pool) = setup().await else { return };
    let storage = Storage::new(pool.clone());
    let versions = storage.state_version();
    let tenant = uid();
    let ds = format!("ds-{}", uid());

    let before = versions.versions().await.unwrap()[KEY_TOOL_POLICIES];
    ToolPolicyRepo::new(pool.clone())
        .upsert(&NewToolPolicy::new(
            &tenant,
            &ds,
            "execute_query",
            ToolPolicy::default(),
        ))
        .await
        .unwrap();
    let after_insert = versions.versions().await.unwrap()[KEY_TOOL_POLICIES];
    assert_eq!(after_insert, before + 1, "upsert 必须 bump 一次");

    // 删除命中行 → 再 bump 一次
    let removed = ToolPolicyRepo::new(pool.clone())
        .delete(&tenant, &ds, "execute_query")
        .await
        .unwrap();
    assert!(removed);
    let after_delete = versions.versions().await.unwrap()[KEY_TOOL_POLICIES];
    assert_eq!(after_delete, after_insert + 1, "删除命中行必须 bump");

    // 删除不存在的行 → 不 bump（没有变化就没有新版本）
    let missing = ToolPolicyRepo::new(pool.clone())
        .delete(&tenant, &ds, "execute_query")
        .await
        .unwrap();
    assert!(!missing);
    let after_miss = versions.versions().await.unwrap()[KEY_TOOL_POLICIES];
    assert_eq!(after_miss, after_delete, "空删除不得 bump");
}

#[tokio::test]
async fn grant_replace_bumps_the_version() {
    let Some(pool) = setup().await else { return };
    let storage = Storage::new(pool.clone());
    let versions = storage.state_version();
    let tenant = uid();

    let before = versions.versions().await.unwrap()[KEY_ROLE_GRANTS];
    RoleGrantRepo::new(pool.clone())
        .replace_for_role(
            &tenant,
            Role::Viewer,
            &[Grant::new(GrantKind::Tool, "execute_query", false)],
        )
        .await
        .unwrap();
    let after = versions.versions().await.unwrap()[KEY_ROLE_GRANTS];
    assert_eq!(after, before + 1, "replace_for_role 必须 bump 一次");

    // 同一个角色再写一次（哪怕内容相同）→ 版本继续单调递增
    RoleGrantRepo::new(pool.clone())
        .replace_for_role(
            &tenant,
            Role::Viewer,
            &[Grant::new(GrantKind::Tool, "execute_query", false)],
        )
        .await
        .unwrap();
    let after_again = versions.versions().await.unwrap()[KEY_ROLE_GRANTS];
    assert_eq!(after_again, after + 1, "重复写也必须 bump（读者靠它判断）");
}
