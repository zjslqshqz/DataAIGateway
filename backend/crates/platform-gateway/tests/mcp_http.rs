//! End-to-end smoke test for the Streamable-HTTP MCP transport (BE-05 / t15).
//!
//! Boots the real `serve_http` server on a loopback port with an in-crate mock
//! [`ToolBackend`], then drives it over HTTP with JSON-RPC to prove the whole
//! path works: HTTP → SDK handler → `McpRouter` → backend.

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use platform_core::{Role, TenantContext};
use platform_gateway::{
    serve_http, server_details, GatewayServerHandler, HttpServeOptions, McpRouter, ToolBackend,
    ToolDescriptor,
};

/// A backend exposing a single `ds-a_echo` tool that echoes its arguments.
struct EchoBackend;

#[async_trait]
impl ToolBackend for EchoBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds-a".into()]
    }

    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds-a_echo",
            "echo the arguments back",
            json!({"type": "object", "properties": {"x": {"type": "string"}}}),
        )]
    }

    async fn call(
        &self,
        _ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, platform_gateway::GatewayError> {
        Ok(json!({ "tool": tool_name, "args": args }))
    }
}

/// Grab a currently-free loopback port (small race, acceptable for a test).
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn request_body(method: &str, extra: Value) -> Value {
    let mut params = serde_json::Map::new();
    params.insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    if let Value::Object(fields) = extra {
        for (k, v) in fields {
            params.insert(k, v);
        }
    }
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
}

/// POST a JSON-RPC request, retrying briefly while the server comes up.
///
/// `Mcp-Method` is required by SEP-2243; `name` (when set) adds the `Mcp-Name`
/// header required for `tools/call`.
async fn post_jsonrpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    name: Option<&str>,
    body: &Value,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut req = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Method", method);
        if let Some(name) = name {
            req = req.header("Mcp-Name", name);
        }
        match req.json(body).send().await {
            Ok(resp) => return resp.text().await.unwrap_or_default(),
            Err(e) if tokio::time::Instant::now() < deadline => {
                let _ = e;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("MCP HTTP server never came up: {e}"),
        }
    }
}

#[tokio::test]
async fn mcp_http_lists_and_calls_tools() {
    let port = free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();

    let router = Arc::new(McpRouter::with_backend(
        vec!["ds-a".into()],
        Arc::new(EchoBackend),
    ));
    let handler =
        GatewayServerHandler::with_fallback(router, TenantContext::new("t1", Role::Admin));
    let details = server_details("gateway-test", "0.0.0-test");

    tokio::spawn(async move {
        // Server runs until the test process ends.
        let _ = serve_http(
            handler,
            details,
            HttpServeOptions::new(addr).with_json_response(true),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/mcp");

    // server/discover — the 2026-07-28 handshake (there is no `initialize`).
    let discover = post_jsonrpc(
        &client,
        &url,
        "server/discover",
        None,
        &request_body("server/discover", json!({})),
    )
    .await;
    assert!(
        !discover.contains("\"error\"") && discover.contains("capabilities"),
        "server/discover handshake failed: {discover}"
    );

    // tools/list
    let list = post_jsonrpc(
        &client,
        &url,
        "tools/list",
        None,
        &request_body("tools/list", json!({})),
    )
    .await;
    assert!(
        list.contains("ds-a_echo"),
        "tools/list did not advertise the tool: {list}"
    );

    // tools/call
    let call = post_jsonrpc(
        &client,
        &url,
        "tools/call",
        Some("ds-a_echo"),
        &request_body(
            "tools/call",
            json!({"name": "ds-a_echo", "arguments": {"x": "hi"}}),
        ),
    )
    .await;
    assert!(
        call.contains("ds-a_echo") && call.contains("\"hi\""),
        "tools/call did not echo through the backend: {call}"
    );
}
