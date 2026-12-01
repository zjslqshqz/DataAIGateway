//! HTTP regression for the AI session workspace (`interfaces.md §57`) — the
//! session CRUD and prompt-template slice. Real router + real PostgreSQL;
//! returns early when `TEST_DATABASE_URL` is unset.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::Router;
use platform_core::{GrantStore, Role};
use platform_storage::{NewTenant, TenantRepo};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

use support::{build_state, build_state_with_ai, build_state_with_ai_full, live_pool, TEST_TENANT};

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"));
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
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

async fn ensure_tenant(pool: &PgPool) {
    let tenants = TenantRepo::new(pool.clone());
    if tenants.get(TEST_TENANT).await.unwrap().is_none() {
        let _ = tenants.create(NewTenant::new(TEST_TENANT, "Default")).await;
    }
}

fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn token_for(harness: &support::Harness, subject: &str) -> String {
    harness
        .auth
        .issue_token(subject, TEST_TENANT, Role::Admin, Vec::new())
        .expect("issue token")
}

#[tokio::test]
async fn disabled_feature_answers_404() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    // Default harness has no AI repo at all (contract default: disabled).
    let harness = build_state(pool.clone(), GrantStore::new());
    let token = token_for(&harness, "ai-disabled");

    let (status, body) = call(&harness.app, "GET", "/api/v1/ai/sessions", &token, None).await;
    assert_eq!(status.as_u16(), 404, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("ai_session_disabled"),
        "{body}"
    );
}

#[tokio::test]
async fn sessions_are_owner_scoped_over_http() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let owner = token_for(&harness, &format!("ai-a-{}", &uid()[..8]));
    let other = token_for(&harness, &format!("ai-b-{}", &uid()[..8]));
    let ds = format!("ai-ds-{}", &uid()[..8]);
    insert_source(&pool, TEST_TENANT, &ds).await;

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &owner,
        Some(json!({
            "title": "demo",
            "context": {
                "datasource_ids": [ds.clone()],
                "tables": [{ "schema": "public", "table": "users" }]
            }
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().expect("session id").to_string();

    let (status, body) = call(&harness.app, "GET", "/api/v1/ai/sessions", &owner, None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 1);

    let (status, _) = call(&harness.app, "GET", "/api/v1/ai/sessions", &other, None).await;
    assert_eq!(status.as_u16(), 200);
    let (_, body) = call(&harness.app, "GET", "/api/v1/ai/sessions", &other, None).await;
    assert!(
        body["data"]["items"].as_array().unwrap().is_empty(),
        "{body}"
    );

    let (status, body) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/ai/sessions/{id}"),
        &other,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 404, "{body}");
    assert_eq!(body["message"], "ai_session_not_found");

    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/ai/sessions/{id}"),
        &other,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 404);

    let (status, body) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/ai/sessions/{id}"),
        &owner,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body["data"]["context"]["datasource_ids"][0], ds);

    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/ai/sessions/{id}"),
        &owner,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 204);
    let (_, body) = call(&harness.app, "GET", "/api/v1/ai/sessions", &owner, None).await;
    assert!(
        body["data"]["items"].as_array().unwrap().is_empty(),
        "{body}"
    );
    cleanup_source(&pool, &ds).await;
}

#[tokio::test]
async fn context_is_validated_and_capped() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let token = token_for(&harness, &format!("ai-c-{}", &uid()[..8]));

    // Not an object.
    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "context": "nope" })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body}");
    assert!(body["message"].as_str().unwrap().contains("context"));

    // Too many tables (> 50).
    let tables: Vec<Value> = (0..51)
        .map(|i| json!({ "schema": "public", "table": format!("t{i}") }))
        .collect();
    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "context": { "tables": tables } })),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("ai_context_too_large"),
        "{body}"
    );
}

#[tokio::test]
async fn session_limit_is_enforced() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let subject = format!("ai-limit-{}", &uid()[..8]);
    let token = token_for(&harness, &subject);

    let repo = harness
        .state
        .ai_sessions
        .as_ref()
        .expect("ai repo attached");
    let mut ids = Vec::new();
    for index in 0..50 {
        let row = repo
            .create(&platform_storage::NewAiSession {
                id: format!("seed-{}-{index}", &uid()[..8]),
                tenant_id: TEST_TENANT.to_string(),
                user_id: subject.clone(),
                title: "seed".into(),
                context: json!({}),
            })
            .await
            .expect("seed session");
        ids.push(row.id);
    }

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "title": "one-too-many" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "{body}");
    assert_eq!(body["message"], "ai_session_limit_reached");

    for id in ids {
        repo.delete(TEST_TENANT, &subject, &id)
            .await
            .expect("cleanup");
    }
}

#[tokio::test]
async fn prompt_templates_crud_builtin_and_duplicate() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let token = token_for(&harness, "ai-tpl");

    let (status, body) = call(
        &harness.app,
        "GET",
        "/api/v1/ai/prompt-templates",
        &token,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let items = body["data"]["items"].as_array().expect("items");
    assert!(items
        .iter()
        .any(|item| item["id"] == "builtin:default" && item["builtin"] == true));

    let name = format!("tpl-{}", &uid()[..8]);
    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/prompt-templates",
        &token,
        Some(json!({ "name": name, "system_prompt": "be brief" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"]
        .as_str()
        .expect("template id")
        .to_string();
    assert_eq!(body["data"]["version"], 1);

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/prompt-templates",
        &token,
        Some(json!({ "name": name, "system_prompt": "dup" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "{body}");

    let new_name = format!("{name}-v2");
    let (status, body) = call(
        &harness.app,
        "PUT",
        &format!("/api/v1/ai/prompt-templates/{id}"),
        &token,
        Some(json!({ "name": new_name, "system_prompt": "be precise" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body["data"]["version"], 2);
    assert_eq!(body["data"]["name"], new_name);

    let (status, body) = call(
        &harness.app,
        "PUT",
        "/api/v1/ai/prompt-templates/builtin%3Adefault",
        &token,
        Some(json!({ "name": "x", "system_prompt": "x" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "{body}");
    assert_eq!(body["message"], "ai_prompt_template_builtin");

    let (status, _) = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/ai/prompt-templates/{id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 204);
    let (status, body) = call(
        &harness.app,
        "DELETE",
        "/api/v1/ai/prompt-templates/builtin%3Adefault",
        &token,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 409);
    assert_eq!(body["message"], "ai_prompt_template_builtin");
}

// ---------------------------------------------------------------------------
// §57.4 SSE message endpoint (scripted model backend)
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use platform_admin::ai::{AiChatBackend, AiChatReply, AiError, AiToolCallRequest};
use support::build_state_with_ai_backend;

struct ScriptedBackend {
    replies: Mutex<VecDeque<AiChatReply>>,
    seen: Mutex<Vec<Vec<Value>>>,
    seen_tools: Mutex<Vec<Vec<Value>>>,
}

impl ScriptedBackend {
    fn new(replies: VecDeque<AiChatReply>) -> Self {
        Self {
            replies: Mutex::new(replies),
            seen: Mutex::new(Vec::new()),
            seen_tools: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl AiChatBackend for ScriptedBackend {
    async fn complete(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
    ) -> Result<AiChatReply, AiError> {
        self.seen.lock().unwrap().push(messages);
        self.seen_tools.lock().unwrap().push(tools);
        Ok(self.replies.lock().unwrap().pop_front().unwrap_or_default())
    }
}

async fn insert_source(pool: &PgPool, tenant: &str, id: &str) {
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, $1, 'sqlite', '{\"type\":\"env\",\"var\":\"AI_TEST_PW\"}', '{}')",
    )
    .bind(id)
    .bind(tenant)
    .execute(pool)
    .await
    .expect("insert datasource");
}

async fn cleanup_source(pool: &PgPool, id: &str) {
    let _ = sqlx::query("DELETE FROM datasources WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await;
}

async fn seed_published_doc(
    pool: &PgPool,
    tenant: &str,
    datasource_id: &str,
    overview: &str,
    summary: &str,
    body: &str,
) {
    let revision = format!("rev-{}", &uid()[..10]);
    sqlx::query(
        "INSERT INTO datasource_doc_revisions \
         (id, tenant_id, datasource_id, status, source_fingerprint, overview_md, table_count, truncated, generator, published_at) \
         VALUES ($1, $2, $3, 'published', 'fp', $4, 1, FALSE, 'deterministic', NOW())",
    )
    .bind(&revision)
    .bind(tenant)
    .bind(datasource_id)
    .bind(overview)
    .execute(pool)
    .await
    .expect("insert doc revision");
    sqlx::query(
        "INSERT INTO datasource_doc_tables \
         (revision_id, schema_name, table_name, table_type, summary, content_md) \
         VALUES ($1, 'public', 'users', 'BASE TABLE', $2, $3)",
    )
    .bind(&revision)
    .bind(summary)
    .bind(body)
    .execute(pool)
    .await
    .expect("insert doc table");
}

async fn call_raw(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, String, String) {
    let builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"));
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request should build");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router should respond");
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should collect");
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

#[tokio::test]
async fn message_requires_a_configured_model() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let token = token_for(&harness, &format!("ai-nomodel-{}", &uid()[..8]));

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "title": "s" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().unwrap().to_string();

    let (status, body) = call(
        &harness.app,
        "POST",
        &format!("/api/v1/ai/sessions/{id}/messages"),
        &token,
        Some(json!({ "content": "hello" })),
    )
    .await;
    assert_eq!(status.as_u16(), 409, "{body}");
    assert_eq!(body["message"], "ai_not_configured");
}

#[tokio::test]
async fn sse_streams_tool_call_then_reply() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;

    let mut replies = VecDeque::new();
    replies.push_back(AiChatReply {
        content: None,
        reasoning: None,
        tool_calls: vec![AiToolCallRequest {
            id: "call-1".into(),
            name: "ds_list_tables".into(),
            arguments: json!({ "schema": "public" }),
        }],
    });
    replies.push_back(AiChatReply {
        content: Some("done".into()),
        reasoning: None,
        tool_calls: Vec::new(),
    });
    let backend: Arc<dyn AiChatBackend> = Arc::new(ScriptedBackend::new(replies));
    let harness =
        build_state_with_ai_backend(pool.clone(), GrantStore::new(), true, false, Some(backend));
    let token = token_for(&harness, &format!("ai-sse-{}", &uid()[..8]));

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "title": "sse" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().unwrap().to_string();

    let (status, content_type, stream) = call_raw(
        &harness.app,
        "POST",
        &format!("/api/v1/ai/sessions/{id}/messages"),
        &token,
        Some(json!({ "content": "list tables" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{stream}");
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    assert!(stream.contains("event: tool_call"), "{stream}");
    assert!(stream.contains("event: tool_result"), "{stream}");
    assert!(stream.contains("\"status\":\"error\""), "{stream}");
    assert!(stream.contains("event: delta"), "{stream}");
    assert!(stream.contains("\"done\""), "{stream}");
    assert!(stream.contains("event: done"), "{stream}");

    let (status, detail) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/ai/sessions/{id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{detail}");
    let messages = detail["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{detail}");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"], "done");
    let calls = detail["data"]["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "{detail}");
    assert_eq!(calls[0]["tool_name"], "ds_list_tables");
    assert_eq!(calls[0]["status"], "error");
}

#[tokio::test]
async fn context_datasources_must_be_visible_and_owned() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let harness = build_state_with_ai(pool.clone(), GrantStore::new(), true);
    let token = token_for(&harness, &format!("ai-vis-{}", &uid()[..8]));

    // Unknown id.
    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "context": { "datasource_ids": ["no-such-ai-ds"] } })),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "{body}");
    assert_eq!(body["message"], "datasource_not_found");

    // Another tenant's source is 404 too.
    let tenants = TenantRepo::new(pool.clone());
    let foreign_tenant = format!("ai-t-{}", &uid()[..8]);
    tenants
        .create(NewTenant::new(&foreign_tenant, "ai other"))
        .await
        .expect("foreign tenant");
    let foreign = format!("ai-foreign-{}", &uid()[..8]);
    insert_source(&pool, &foreign_tenant, &foreign).await;

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "context": { "datasource_ids": [foreign.clone()] } })),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "{body}");
    assert_eq!(body["message"], "datasource_not_found");

    cleanup_source(&pool, &foreign).await;
    tenants
        .delete_cascade(&foreign_tenant)
        .await
        .expect("cleanup tenant");
}

#[tokio::test]
async fn published_docs_are_injected_into_the_system_prompt() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let ds = format!("ai-doc-ds-{}", &uid()[..8]);
    insert_source(&pool, TEST_TENANT, &ds).await;
    seed_published_doc(
        &pool,
        TEST_TENANT,
        &ds,
        "OVERVIEW-MARKER",
        "SUMMARY-MARKER",
        "TABLE-BODY-MARKER",
    )
    .await;

    let mut replies = VecDeque::new();
    replies.push_back(AiChatReply {
        content: Some("ok".into()),
        reasoning: None,
        tool_calls: Vec::new(),
    });
    let backend = Arc::new(ScriptedBackend::new(replies));
    let backend_trait: Arc<dyn AiChatBackend> = backend.clone();
    let harness = build_state_with_ai_backend(
        pool.clone(),
        GrantStore::new(),
        true,
        false,
        Some(backend_trait),
    );
    let token = token_for(&harness, &format!("ai-doc-{}", &uid()[..8]));

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({
            "title": "docs",
            "context": {
                "datasource_ids": [ds.clone()],
                "tables": [{ "schema": "public", "table": "users" }]
            }
        })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().unwrap().to_string();

    let (status, _content_type, stream) = call_raw(
        &harness.app,
        "POST",
        &format!("/api/v1/ai/sessions/{id}/messages"),
        &token,
        Some(json!({ "content": "summarize" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{stream}");

    let system = {
        let seen = backend.seen.lock().unwrap();
        seen.first()
            .and_then(|messages| messages.first())
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    assert!(system.contains("Published documentation"), "{system}");
    assert!(system.contains("OVERVIEW-MARKER"), "{system}");
    assert!(system.contains("SUMMARY-MARKER"), "{system}");
    assert!(system.contains("TABLE-BODY-MARKER"), "{system}");

    let _ = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/ai/sessions/{id}"),
        &token,
        None,
    )
    .await;
    cleanup_source(&pool, &ds).await;
}

struct StreamingBackend {
    chunks: Vec<String>,
}

#[async_trait::async_trait]
impl AiChatBackend for StreamingBackend {
    async fn complete(
        &self,
        _messages: Vec<Value>,
        _tools: Vec<Value>,
    ) -> Result<AiChatReply, AiError> {
        Ok(AiChatReply::default())
    }

    async fn complete_stream(
        &self,
        _messages: Vec<Value>,
        _tools: Vec<Value>,
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
        on_reasoning: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<AiChatReply, AiError> {
        for chunk in ["推理", "步骤"] {
            on_reasoning(chunk);
        }
        for chunk in &self.chunks {
            on_delta(chunk);
        }
        Ok(AiChatReply {
            content: Some(self.chunks.concat()),
            reasoning: Some("推理步骤".into()),
            tool_calls: Vec::new(),
        })
    }
}

#[tokio::test]
async fn sse_forwards_provider_token_deltas() {
    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;
    let backend: Arc<dyn AiChatBackend> = Arc::new(StreamingBackend {
        chunks: vec!["he".into(), "llo".into()],
    });
    let harness =
        build_state_with_ai_backend(pool.clone(), GrantStore::new(), true, false, Some(backend));
    let token = token_for(&harness, &format!("ai-token-{}", &uid()[..8]));

    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "title": "stream" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().unwrap().to_string();

    let (status, _ct, stream) = call_raw(
        &harness.app,
        "POST",
        &format!("/api/v1/ai/sessions/{id}/messages"),
        &token,
        Some(json!({ "content": "hi" })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{stream}");
    assert!(stream.contains("\"text\":\"he\""), "{stream}");
    assert!(stream.contains("\"text\":\"llo\""), "{stream}");
    assert!(stream.contains("event: reasoning"), "{stream}");
    assert!(stream.contains("\"text\":\"推理\""), "{stream}");

    let (status, detail) = call(
        &harness.app,
        "GET",
        &format!("/api/v1/ai/sessions/{id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{detail}");
    assert_eq!(detail["data"]["messages"][1]["content"], "hello");

    let _ = call(
        &harness.app,
        "DELETE",
        &format!("/api/v1/ai/sessions/{id}"),
        &token,
        None,
    )
    .await;
}

#[tokio::test]
async fn write_tool_requires_deployment_switch_and_message_approval() {
    use platform_gateway::ToolDescriptor;

    let Some(pool) = live_pool().await else {
        return;
    };
    ensure_tenant(&pool).await;

    let tools = vec![ToolDescriptor {
        name: "ds_execute_statement".into(),
        description: "write".into(),
        input_schema: json!({ "type": "object" }),
        output_schema: None,
    }];
    let tool_backend: Arc<dyn platform_gateway::ToolBackend> =
        Arc::new(support::StubBackend { tools });

    let mut replies = VecDeque::new();
    for _ in 0..4 {
        replies.push_back(AiChatReply {
            content: Some("ok".into()),
            reasoning: None,
            tool_calls: Vec::new(),
        });
    }
    let model = Arc::new(ScriptedBackend::new(replies));
    let model_trait: Arc<dyn AiChatBackend> = model.clone();

    // Deployment switch ON: approval alone decides visibility.
    let harness = build_state_with_ai_full(
        pool.clone(),
        GrantStore::new(),
        false,
        true,
        Some(model_trait),
        Some(tool_backend.clone()),
    );
    let token = token_for(&harness, &format!("ai-write-{}", &uid()[..8]));
    let (status, body) = call(
        &harness.app,
        "POST",
        "/api/v1/ai/sessions",
        &token,
        Some(json!({ "title": "write" })),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{body}");
    let id = body["data"]["id"].as_str().unwrap().to_string();

    for approve in [false, true] {
        let (status, stream) = {
            let (status, _ct, stream) = call_raw(
                &harness.app,
                "POST",
                &format!("/api/v1/ai/sessions/{id}/messages"),
                &token,
                Some(json!({ "content": "go", "approve_write_tools": approve })),
            )
            .await;
            (status, stream)
        };
        assert_eq!(status.as_u16(), 200, "{stream}");
    }
    {
        let seen = model.seen_tools.lock().unwrap();
        assert!(seen[0].is_empty(), "approval off must hide the write tool");
        let names: Vec<String> = seen[1]
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(names, vec!["ds_execute_statement"]);
    }

    // Deployment switch OFF: approval cannot expose the write tool.
    let model2 = Arc::new(ScriptedBackend::new(VecDeque::from(vec![AiChatReply {
        content: Some("ok".into()),
        reasoning: None,
        tool_calls: Vec::new(),
    }])));
    let model2_trait: Arc<dyn AiChatBackend> = model2.clone();
    let harness2 = build_state_with_ai_full(
        pool.clone(),
        GrantStore::new(),
        false,
        false,
        Some(model2_trait),
        Some(tool_backend),
    );
    let token2 = token_for(&harness2, &format!("ai-write2-{}", &uid()[..8]));
    let (_, body) = call(
        &harness2.app,
        "POST",
        "/api/v1/ai/sessions",
        &token2,
        Some(json!({ "title": "write2" })),
    )
    .await;
    let id2 = body["data"]["id"].as_str().unwrap().to_string();
    let (status, _ct, stream) = call_raw(
        &harness2.app,
        "POST",
        &format!("/api/v1/ai/sessions/{id2}/messages"),
        &token2,
        Some(json!({ "content": "go", "approve_write_tools": true })),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "{stream}");
    assert!(
        model2.seen_tools.lock().unwrap()[0].is_empty(),
        "deployment switch off must hide the write tool"
    );
}
