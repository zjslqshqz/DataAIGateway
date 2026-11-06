use std::sync::Arc;

use async_trait::async_trait;
use platform_core::{Role, TenantContext};
use platform_gateway::error::GatewayError;
use platform_gateway::rmcp_http::{build_router, PartsIdentity, TenantResolver};
use platform_gateway::rmcp_server::RmcpServer;
use platform_gateway::router::{McpRouter, ToolBackend, ToolDescriptor};
use serde_json::{json, Value};

struct EchoBackend;

#[async_trait]
impl ToolBackend for EchoBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds".into()]
    }

    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds_echo",
            "echo args",
            json!({"type":"object","properties":{"x":{"type":"string"}}}),
        )]
    }

    async fn call(
        &self,
        ctx: &TenantContext,
        tool: &str,
        args: Value,
    ) -> Result<Value, GatewayError> {
        Ok(json!({"tenant": ctx.tenant_id, "tool": tool, "args": args}))
    }
}

async fn start() -> (String, tokio::task::JoinHandle<()>) {
    start_with_hosts(vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]).await
}

async fn start_with_hosts(hosts: Vec<String>) -> (String, tokio::task::JoinHandle<()>) {
    start_with_backend(Arc::new(EchoBackend), hosts).await
}

async fn start_with_backend(
    backend: Arc<dyn ToolBackend>,
    hosts: Vec<String>,
) -> (String, tokio::task::JoinHandle<()>) {
    let router = McpRouter::with_backend(vec!["ds".into()], backend);
    let server = RmcpServer::new(Arc::new(router), Arc::new(PartsIdentity));
    struct MapResolver;

    #[async_trait]
    impl TenantResolver for MapResolver {
        async fn resolve(&self, token: &str) -> Option<TenantContext> {
            match token {
                "token-a" => Some(TenantContext::new("tenant-a", Role::Admin)),
                "token-b" => Some(TenantContext::new("tenant-b", Role::Admin)),
                _ => None,
            }
        }
    }

    let resolver: Arc<dyn TenantResolver> = Arc::new(MapResolver);
    let app = build_router(server, resolver, hosts);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/mcp"), handle)
}

/// Returns a 429-shaped error for every call, so the HTTP transport mapping
/// (JSON-RPC error `data`) is exercised for real.
struct LimitedBackend;

#[async_trait]
impl ToolBackend for LimitedBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds".into()]
    }

    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds_limited",
            "always rate limited",
            json!({"type":"object"}),
        )]
    }

    async fn call(
        &self,
        _ctx: &TenantContext,
        _tool: &str,
        _args: Value,
    ) -> Result<Value, GatewayError> {
        Err(GatewayError::RateLimited {
            target: "ds".into(),
            retry_after_secs: 5,
        })
    }
}

/// §10.3 / T-01: the MCP transport must carry `retry_after_secs` in the
/// JSON-RPC error `data`, not just in the Rust error type.
#[tokio::test]
async fn rate_limited_tool_call_carries_retry_after_in_mcp_error_data() {
    let (url, h) = start_with_backend(
        Arc::new(LimitedBackend),
        vec!["localhost".into(), "127.0.0.1".into(), "::1".into()],
    )
    .await;
    let client = reqwest::Client::new();
    let (status, body, _) = post(
        &client,
        &url,
        Some("token-a"),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"ds_limited","arguments":{},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    // Streamable HTTP answers over SSE: one `data: {json}` line.
    let payload = body
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap_or(&body);
    let value: Value =
        serde_json::from_str(payload).unwrap_or_else(|e| panic!("parse {e}: body={body}"));
    assert_eq!(value["error"]["code"], json!(-32000), "body={body}");
    assert_eq!(value["error"]["data"]["code"], json!("rate_limited"));
    assert_eq!(value["error"]["data"]["retry_after_secs"], json!(5));
    assert_eq!(value["error"]["data"]["quota_remaining"], Value::Null);
    h.abort();
}

async fn post(
    client: &reqwest::Client,
    url: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: Value,
) -> (u16, String, Option<String>) {
    post_with_host(client, url, token, session, body, None).await
}

async fn post_with_host(
    client: &reqwest::Client,
    url: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: Value,
    host: Option<&str>,
) -> (u16, String, Option<String>) {
    let mut req = client
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header(
            "Mcp-Method",
            body.get("method").and_then(|m| m.as_str()).unwrap_or(""),
        );
    if let Some(name) = body.pointer("/params/name").and_then(|v| v.as_str()) {
        req = req.header("Mcp-Name", name);
    }
    let mut req = req.json(&body);
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    if let Some(s) = session {
        req = req.header("Mcp-Session-Id", s);
    }
    if let Some(h) = host {
        // 自定义域名 / 反代场景：Host 与 URL 的 authority 不同（§6.1 第 4 条）。
        req = req.header("Host", h);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let sid = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let text = resp.text().await.unwrap_or_default();
    (status, text, sid)
}

#[tokio::test]
async fn missing_token_is_401() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();
    let (status, _, _) = post(
        &client,
        &url,
        None,
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}),
    )
    .await;
    assert_eq!(status, 401);
    h.abort();
}

#[tokio::test]
async fn shim_adds_protocol_version_header() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();
    let (status, body, _) = post(
        &client,
        &url,
        Some("token-a"),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("ds_echo"), "body={body}");
    h.abort();
}

#[tokio::test]
async fn tools_call_2026_works_without_version_header() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();
    let (status, body, _) = post(
        &client,
        &url,
        Some("token-a"),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"ds_echo","arguments":{"x":"hi"},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
        }}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("tenant-a"), "body={body}");
    h.abort();
}

#[tokio::test]
async fn legacy_2025_06_18_flow_and_session_is_pinned_to_the_first_tenant() {
    let (url, h) = start().await;
    let client = reqwest::Client::new();

    let (status, body, sid) = post(
        &client,
        &url,
        Some("token-a"),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"legacy","version":"1"}
        }}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("2025-06-18"), "body={body}");
    let sid = sid.expect("server must return mcp-session-id");

    let (status, _, _) = post(
        &client,
        &url,
        Some("token-a"),
        Some(&sid),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    assert_eq!(status, 202);

    let (status, body, _) = post(
        &client,
        &url,
        Some("token-a"),
        Some(&sid),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("ds_echo"), "body={body}");

    // 会话已绑定 tenant-a：换 tenant-b 的 token 必须 403。
    // 反向用例：去掉 session_tenant_pin 中间件，这里会变成 200 且返回 tenant-b。
    let (status, body, _) = post(
        &client,
        &url,
        Some("token-b"),
        Some(&sid),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"ds_echo","arguments":{"x":"hi"}
        }}),
    )
    .await;
    assert_eq!(
        status, 403,
        "cross-tenant session reuse must be rejected: {body}"
    );

    // 原身份继续可用。
    let (status, body, _) = post(
        &client,
        &url,
        Some("token-a"),
        Some(&sid),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"ds_echo","arguments":{"x":"hi"}
        }}),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("tenant-a"), "body={body}");
    h.abort();
}

/// §6.1 第 4 条：入口 Host 白名单（DNS-rebinding 防护）。
/// 反向用例：默认 loopback 白名单下，自定义 Host 即使令牌正确也 **403**；
/// 把该 Host 加入白名单后同一请求 **200**。
#[tokio::test]
async fn host_header_must_be_in_allowlist() {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{
        "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}
    }});
    let client = reqwest::Client::new();

    let (url, h) =
        start_with_hosts(vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]).await;
    let (status, text, _) = post_with_host(
        &client,
        &url,
        Some("token-a"),
        None,
        body.clone(),
        Some("ai.scduan.com"),
    )
    .await;
    assert_eq!(
        status, 403,
        "default loopback allowlist must reject a custom Host: {text}"
    );
    assert!(text.contains("Host header is not allowed"), "body={text}");
    h.abort();

    let (url, h) = start_with_hosts(vec!["ai.scduan.com".into()]).await;
    let (status, text, _) = post_with_host(
        &client,
        &url,
        Some("token-a"),
        None,
        body,
        Some("ai.scduan.com"),
    )
    .await;
    assert_eq!(
        status, 200,
        "custom Host must pass once allowlisted: {text}"
    );
    assert!(text.contains("ds_echo"), "body={text}");
    h.abort();
}
