//! AI session repo integration tests (`interfaces.md §57`) against real PG16.
//!
//! Skipped unless `TEST_DATABASE_URL` is set; point it at a scratch database.

use platform_core::PlatformError;
use platform_storage::{
    migrator, AiSessionRepo, NewAiPromptTemplate, NewAiSession, NewTenant, NewToolCall, TenantRepo,
};
use serde_json::json;
use sqlx::PgPool;

async fn setup() -> Option<(PgPool, AiSessionRepo, TenantRepo)> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    migrator().run(&pool).await.ok()?;
    Some((
        pool.clone(),
        AiSessionRepo::new(pool.clone()),
        TenantRepo::new(pool),
    ))
}

fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

async fn tenant(repo: &TenantRepo) -> String {
    let id = format!("ai-{}", &uid()[..8]);
    repo.create(NewTenant::new(&id, "ai test"))
        .await
        .expect("create tenant");
    id
}

fn session(tenant_id: &str, user_id: &str) -> NewAiSession {
    NewAiSession {
        id: format!("s-{}", &uid()[..12]),
        tenant_id: tenant_id.to_string(),
        user_id: user_id.to_string(),
        title: "demo".into(),
        context: json!({"datasource_ids": ["ds-1"], "tables": [{"schema": "public", "table": "users"}]}),
    }
}

#[tokio::test]
async fn sessions_are_owner_scoped_and_cascade_on_tenant_delete() {
    let Some((_pool, repo, tenants)) = setup().await else {
        return;
    };
    let tenant_id = tenant(&tenants).await;
    let created = repo
        .create(&session(&tenant_id, "user-a"))
        .await
        .expect("create session");
    assert_eq!(created.title, "demo");
    assert_eq!(created.context["datasource_ids"][0], "ds-1");
    assert_eq!(repo.count(&tenant_id, "user-a").await.unwrap(), 1);
    assert_eq!(repo.count(&tenant_id, "user-b").await.unwrap(), 0);

    let list = repo.list(&tenant_id, "user-a", 50).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(repo
        .list(&tenant_id, "user-b", 50)
        .await
        .unwrap()
        .is_empty());

    assert!(repo
        .get(&tenant_id, "user-a", &created.id)
        .await
        .unwrap()
        .is_some());
    assert!(repo
        .get(&tenant_id, "user-b", &created.id)
        .await
        .unwrap()
        .is_none());

    // Another user cannot delete the row.
    assert!(!repo
        .delete(&tenant_id, "user-b", &created.id)
        .await
        .unwrap());
    assert_eq!(
        repo.count(&tenant_id, "user-a").await.unwrap(),
        1,
        "other user's delete must not remove the row"
    );

    assert!(repo
        .delete(&tenant_id, "user-a", &created.id)
        .await
        .unwrap());
    assert_eq!(repo.count(&tenant_id, "user-a").await.unwrap(), 0);

    tenants.delete_cascade(&tenant_id).await.expect("cleanup");
}

#[tokio::test]
async fn messages_get_contiguous_sequence_numbers() {
    let Some((_pool, repo, tenants)) = setup().await else {
        return;
    };
    let tenant_id = tenant(&tenants).await;
    let created = repo
        .create(&session(&tenant_id, "user-a"))
        .await
        .expect("create session");

    assert_eq!(
        repo.append_message(&created.id, "user", "hi")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        repo.append_message(&created.id, "assistant", "hello")
            .await
            .unwrap(),
        2
    );
    let messages = repo.list_messages(&created.id).await.unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].seq, 1);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[1].content, "hello");

    repo.touch(&tenant_id, "user-a", &created.id).await.unwrap();
    tenants.delete_cascade(&tenant_id).await.expect("cleanup");
}

#[tokio::test]
async fn tool_calls_round_trip() {
    let Some((_pool, repo, tenants)) = setup().await else {
        return;
    };
    let tenant_id = tenant(&tenants).await;
    let created = repo
        .create(&session(&tenant_id, "user-a"))
        .await
        .expect("create session");
    let seq = repo.append_message(&created.id, "user", "q").await.unwrap();

    repo.append_tool_call(
        &created.id,
        &NewToolCall {
            message_seq: seq,
            call_index: 0,
            tool_name: "ds_list_tables",
            arguments: json!({"schema": "public"}),
            status: "denied",
            result_excerpt: None,
            error: Some("forbidden"),
        },
    )
    .await
    .expect("append tool call");

    let calls = repo.list_tool_calls(&created.id).await.unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_name, "ds_list_tables");
    assert_eq!(calls[0].status, "denied");
    assert_eq!(calls[0].arguments["schema"], "public");
    assert_eq!(calls[0].error.as_deref(), Some("forbidden"));

    tenants.delete_cascade(&tenant_id).await.expect("cleanup");
}

#[tokio::test]
async fn prompt_templates_are_tenant_scoped_unique_and_versioned() {
    let Some((_pool, repo, tenants)) = setup().await else {
        return;
    };
    let tenant_a = tenant(&tenants).await;
    let tenant_b = tenant(&tenants).await;
    let name = format!("tpl-{}", &uid()[..8]);

    let created = repo
        .create_template(&NewAiPromptTemplate {
            id: format!("t-{}", &uid()[..12]),
            tenant_id: tenant_a.clone(),
            name: name.clone(),
            system_prompt: "be brief".into(),
        })
        .await
        .expect("create template");
    assert_eq!(created.version, 1);

    // Same name in the same tenant conflicts.
    let dup = repo
        .create_template(&NewAiPromptTemplate {
            id: format!("t-{}", &uid()[..12]),
            tenant_id: tenant_a.clone(),
            name: name.clone(),
            system_prompt: "other".into(),
        })
        .await;
    assert!(matches!(dup, Err(PlatformError::Conflict(_))));

    // Same name in another tenant is fine.
    let other = repo
        .create_template(&NewAiPromptTemplate {
            id: format!("t-{}", &uid()[..12]),
            tenant_id: tenant_b.clone(),
            name: name.clone(),
            system_prompt: "other".into(),
        })
        .await
        .expect("other tenant template");
    assert_eq!(repo.list_templates(&tenant_a).await.unwrap().len(), 1);
    assert!(repo
        .get_template(&tenant_a, &other.id)
        .await
        .unwrap()
        .is_none());

    let renamed = format!("{name}-v2");
    let updated = repo
        .update_template(&tenant_a, &created.id, &renamed, "be precise")
        .await
        .expect("update")
        .expect("row");
    assert_eq!(updated.version, 2);
    assert_eq!(updated.name, renamed);

    assert!(repo.delete_template(&tenant_a, &created.id).await.unwrap());
    assert!(repo.list_templates(&tenant_a).await.unwrap().is_empty());

    tenants.delete_cascade(&tenant_a).await.expect("cleanup a");
    tenants.delete_cascade(&tenant_b).await.expect("cleanup b");
}
