//! rmcp 默认实现的 resources / prompts 线上用例（2025-06-18 与 2026-07-28 双分支）。
//!
//! 与旧 `mcp_resources_http.rs` 等价，但打的是 **默认实现**（rmcp），
//! 用真实 SQLite 数据源 + 真实 catalog，覆盖 rmcp 默认实现的 2025 / 2026 两条分支。

use std::sync::Arc;
use std::time::Duration;

use platform_core::{
    DatabaseType, DocsCatalog, GrantStore, PlatformError, PublishedDocTable, PublishedDocs,
    PublishedTableDoc, Role, TenantContext,
};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_gateway::rmcp_http::{build_router, PartsIdentity, TenantResolver};
use platform_gateway::rmcp_server::RmcpServer;
use platform_gateway::DatasourceToolBackend;
use platform_gateway::McpRouter;
use platform_mcp_server::{Limits, McpCatalog};
use serde_json::{json, Value};

async fn temp_db() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("rmcp-res-{}-{nanos}.db", std::process::id()));
    let path_str = path.to_string_lossy().to_string();
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path_str)
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    path_str
}

struct FakeDocs;

#[async_trait::async_trait]
impl DocsCatalog for FakeDocs {
    async fn published_docs(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<PublishedDocs>, PlatformError> {
        if tenant_id != "t1" || datasource_id != "local" {
            return Ok(None);
        }
        Ok(Some(PublishedDocs {
            revision_id: "rev-test".into(),
            generated_at: chrono::Utc::now(),
            stale: false,
            overview_md: "# Data source `local`".into(),
            tables: vec![PublishedDocTable {
                schema: "main".into(),
                table: "users".into(),
                table_type: Some("BASE TABLE".into()),
                summary: "main.users: 2 columns".into(),
            }],
        }))
    }

    async fn published_table_doc(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        schema: &str,
        table: &str,
    ) -> Result<Option<PublishedTableDoc>, PlatformError> {
        if tenant_id != "t1" || datasource_id != "local" || schema != "main" || table != "users" {
            return Ok(None);
        }
        Ok(Some(PublishedTableDoc {
            schema: "main".into(),
            table: "users".into(),
            content_md: "# main.users\n\nPublished.".into(),
        }))
    }
}

async fn start() -> (String, tokio::task::JoinHandle<()>) {
    let path = temp_db().await;
    let mut spec = DataSourceSpec::new(
        "local",
        "t1",
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "UNUSED".into(),
        },
    );
    spec.database = Some(path);
    spec.readonly = false;

    let registry = Arc::new(DataSourceRegistry::new());
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .unwrap();

    let catalog =
        McpCatalog::new(registry.clone(), GrantStore::new()).with_docs(Arc::new(FakeDocs));
    let backend = DatasourceToolBackend::from_registry(registry.clone(), Limits::default());
    let router = Arc::new(McpRouter::with_backend(registry.ids(), Arc::new(backend)));
    let server = RmcpServer::new(router, Arc::new(PartsIdentity)).with_catalog(catalog);

    struct Resolver;
    #[async_trait::async_trait]
    impl TenantResolver for Resolver {
        async fn resolve(&self, token: &str) -> Option<TenantContext> {
            (token == "test-token").then(|| TenantContext::new("t1", Role::Admin))
        }
    }
    let app = build_router(
        server,
        Arc::new(Resolver),
        vec!["localhost".into(), "127.0.0.1".into(), "::1".into()],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/mcp"), handle)
}

async fn post(
    client: &reqwest::Client,
    url: &str,
    session: Option<&str>,
    body: Value,
) -> (u16, String, Option<String>) {
    let method = body.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let mut req = client
        .post(url)
        .header("Authorization", "Bearer test-token")
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("Mcp-Method", method);
    if let Some(name) = body
        .pointer("/params/name")
        .and_then(|v| v.as_str())
        .or_else(|| body.pointer("/params/uri").and_then(|v| v.as_str()))
    {
        req = req.header("Mcp-Name", name);
    }
    if let Some(session) = session {
        req = req.header("Mcp-Session-Id", session);
    }
    let resp = req.json(&body).send().await.unwrap();
    let status = resp.status().as_u16();
    let sid = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    (status, resp.text().await.unwrap_or_default(), sid)
}

fn meta_2026() -> Value {
    json!({"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}})
}

#[tokio::test]
async fn rmcp_serves_resources_and_prompts_2026() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();

    let (status, body, _) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":1,"method":"resources/list","params":meta_2026()
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("db://local/schemas"), "body={body}");

    let (status, body, _) = post(&client, &url, None, json!({
        "jsonrpc":"2.0","id":2,"method":"resources/read","params":{
            "uri":"db://local/schemas",
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }
    }))
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("schemas"), "body={body}");

    let (status, body, _) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":3,"method":"prompts/list","params":meta_2026()
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("analyze_table"), "body={body}");
    h.abort();
}

#[tokio::test]
async fn rmcp_serves_resources_and_prompts_2025() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();

    let (status, body, sid) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"res","version":"1"}
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    let sid = sid.expect("session id");

    post(
        &client,
        &url,
        Some(&sid),
        json!({
            "jsonrpc":"2.0","method":"notifications/initialized"
        }),
    )
    .await;

    let (status, body, _) = post(
        &client,
        &url,
        Some(&sid),
        json!({
            "jsonrpc":"2.0","id":2,"method":"resources/list","params":{}
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("db://local/schemas"), "body={body}");

    let (status, body, _) = post(
        &client,
        &url,
        Some(&sid),
        json!({
            "jsonrpc":"2.0","id":3,"method":"prompts/list","params":{}
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("analyze_table"), "body={body}");

    let (status, body, _) = post(
        &client,
        &url,
        Some(&sid),
        json!({
            "jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"db://local/schemas"}
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("schemas"), "body={body}");

    tokio::time::sleep(Duration::from_millis(50)).await;
    h.abort();
}

#[tokio::test]
async fn rmcp_serves_only_published_docs() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();

    let (status, body, _) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":10,"method":"resources/list","params":meta_2026()
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("db://local/docs"), "body={body}");

    let (status, body, _) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":11,"method":"resources/read","params":{
                "uri":"db://local/docs","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("rev-test"), "body={body}");
    assert!(body.contains("main.users"), "body={body}");

    let (status, body, _) = post(
        &client,
        &url,
        None,
        json!({
            "jsonrpc":"2.0","id":12,"method":"resources/read","params":{
                "uri":"db://local/table/main/users/doc","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("Published."), "body={body}");
    h.abort();
}
