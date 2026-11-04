//! Live check that the Streamable-HTTP transport actually serves the
//! `resources/*` and `prompts/*` methods (not merely that the handler methods
//! compile).
//!
//! Boots the **real** `serve_http` with the same options production uses (SSE,
//! JWT bearer auth) and a real SQLite-backed catalog, then drives all five
//! methods over raw TCP — so a regression that only shows up on the wire (e.g.
//! the request falling through to the SDK's custom-request path) is caught.
//!
//! 2026-11-05：默认 `3001` 已切到 rmcp；本文件覆盖的是**旧 SDK 回滚实现**。
//! 默认实现的等价覆盖见 `rmcp_http.rs` / `rmcp_resources.rs`；删除旧 SDK 时一并移除。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use platform_auth::AuthService;
use platform_core::{DatabaseType, GrantStore, Role, TenantContext};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_gateway::{
    serve_http, server_details, DatasourceToolBackend, GatewayServerHandler, HttpServeOptions,
    JwtSdkAuthProvider, McpRouter,
};
use platform_mcp_server::{Limits, McpCatalog};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn free_addr() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

/// A unique path for the throwaway SQLite file backing the data source.
fn temp_db_path() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("gw-res-{}-{nanos}.db", std::process::id()))
}

/// Boot the production-shaped MCP HTTP server with a catalog backed by a real
/// SQLite data source named `local`.
async fn spawn_server() -> (SocketAddr, AuthService) {
    let path = temp_db_path();
    let path_str = path.to_string_lossy().to_string();
    {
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
    }

    let mut spec = DataSourceSpec::new(
        "local",
        "t1",
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "UNUSED".into(),
        },
    );
    spec.database = Some(path_str);
    spec.readonly = false;

    let registry = Arc::new(DataSourceRegistry::new());
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .unwrap();

    let catalog = McpCatalog::new(registry.clone(), GrantStore::new());
    let backend = DatasourceToolBackend::from_registry(registry.clone(), Limits::default());
    let router = Arc::new(McpRouter::with_backend(registry.ids(), Arc::new(backend)));
    let handler =
        GatewayServerHandler::with_fallback(router, TenantContext::new("t1", Role::Admin))
            .with_catalog(catalog);

    let addr = free_addr();
    let auth = AuthService::new("resources-http-secret", 3600);
    let provider = Arc::new(JwtSdkAuthProvider::new(auth.clone()));
    let details = server_details("gateway-resources-test", "0.0.0-test");
    // Same options as production: SSE responses + JWT bearer auth.
    let options = HttpServeOptions::new(addr).with_auth(provider);

    tokio::spawn(async move {
        let _ = serve_http(handler, details, options).await;
    });

    for _ in 0..100 {
        if TcpStream::connect(addr).await.is_ok() {
            return (addr, auth);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("MCP server did not start on {addr}");
}

/// POST one JSON-RPC request and return the raw response text.
///
/// SEP-2243 requires `Mcp-Method`, and methods that address a named target
/// (`resources/read`, `prompts/get`) also require `Mcp-Name` per the error the
/// SDK returns otherwise.
async fn post(
    addr: SocketAddr,
    token: &str,
    method: &str,
    mcp_name: Option<&str>,
    extra: serde_json::Value,
) -> String {
    let mut params = serde_json::Map::new();
    params.insert(
        "_meta".into(),
        serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    if let serde_json::Value::Object(fields) = extra {
        for (k, v) in fields {
            params.insert(k, v);
        }
    }
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
    .to_string();

    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nMcp-Method: {method}\r\n"
    );
    if let Some(name) = mcp_name {
        request.push_str(&format!("Mcp-Name: {name}\r\n"));
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();

    let mut buf = [0u8; 2048];
    let mut acc: Vec<u8> = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => acc.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&acc).to_string()
}

#[tokio::test]
async fn mcp_http_serves_resources_and_prompts() {
    let (addr, auth) = spawn_server().await;
    let token = auth
        .issue_token("u1", "t1", Role::Admin, vec![])
        .expect("issue token");

    let list = post(addr, &token, "resources/list", None, serde_json::json!({})).await;
    assert!(
        list.contains("db://local/schemas") && list.contains("db://local/tables"),
        "resources/list did not return the catalogue: {list}"
    );
    assert!(
        !list.contains("-32601"),
        "resources/list method-not-found: {list}"
    );

    let templates = post(
        addr,
        &token,
        "resources/templates/list",
        None,
        serde_json::json!({}),
    )
    .await;
    assert!(
        templates.contains("db://local/table/{schema}/{table}/ddl"),
        "resources/templates/list did not return the template: {templates}"
    );

    let read = post(
        addr,
        &token,
        "resources/read",
        Some("db://local/schemas"),
        serde_json::json!({"uri": "db://local/schemas"}),
    )
    .await;
    assert!(
        read.contains("schemas") && read.contains("main") && read.contains("db://local/schemas"),
        "resources/read did not return the schemas: {read}"
    );
    assert!(
        !read.contains("-32601"),
        "resources/read method-not-found: {read}"
    );

    let prompts = post(addr, &token, "prompts/list", None, serde_json::json!({})).await;
    assert!(
        prompts.contains("analyze_table") && prompts.contains("explain_query"),
        "prompts/list did not return the templates: {prompts}"
    );
    assert!(
        !prompts.contains("-32601"),
        "prompts/list method-not-found: {prompts}"
    );

    let get = post(
        addr,
        &token,
        "prompts/get",
        Some("analyze_table"),
        serde_json::json!({
            "name": "analyze_table",
            "arguments": {"datasource_id": "local", "table": "users"}
        }),
    )
    .await;
    assert!(
        get.contains("users") && get.contains("role") && get.contains("user"),
        "prompts/get did not render the prompt: {get}"
    );
    assert!(
        !get.contains("-32601"),
        "prompts/get method-not-found: {get}"
    );
}
