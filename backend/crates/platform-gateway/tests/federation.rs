//! End-to-end federation test (BE-16 / t16).
//!
//! Boots a mock upstream MCP server (our own `serve_http` + a stub backend),
//! registers it as an external target, then proves the gateway merges its tools
//! with a `<target>_` prefix and forwards a call to it.

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use platform_core::{Role, TenantContext};
use platform_gateway::{
    serve_http, server_details, FederationBackend, GatewayServerHandler, HttpServeOptions,
    McpRouter, ToolBackend, ToolDescriptor,
};
use platform_storage::{ExternalTarget, ExternalTargetRepo, ExternalTransport};

/// Upstream mock exposing `<ds-a>_echo`.
struct EchoBackend;

#[async_trait]
impl ToolBackend for EchoBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds-a".into()]
    }
    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds-a_echo",
            "echo",
            json!({"type": "object"}),
        )]
    }
    async fn call(
        &self,
        _ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, platform_gateway::GatewayError> {
        Ok(json!({"echoed": tool_name, "args": args}))
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

/// Start a mock upstream MCP server; returns its `/mcp` URL.
async fn start_upstream() -> String {
    let port = free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let router = Arc::new(McpRouter::with_backend(
        vec!["ds-a".into()],
        Arc::new(EchoBackend),
    ));
    let handler =
        GatewayServerHandler::with_fallback(router, TenantContext::new("upstream", Role::Admin));
    let details = server_details("upstream", "0.0.0-test");
    tokio::spawn(async move {
        let _ = serve_http(
            handler,
            details,
            HttpServeOptions::new(addr).with_json_response(true),
        )
        .await;
    });
    // Give the listener a moment to bind.
    tokio::time::sleep(Duration::from_millis(200)).await;
    format!("http://127.0.0.1:{port}/mcp")
}

fn target(name: &str, url: &str) -> ExternalTarget {
    ExternalTarget {
        id: format!("id-{name}"),
        tenant_id: "t1".into(),
        name: name.into(),
        url: url.into(),
        transport: ExternalTransport::Http,
        auth_ref: None,
        enabled: true,
        created_at: chrono::Utc::now(),
    }
}

fn backend() -> FederationBackend {
    let pool = sqlx::PgPool::connect_lazy("postgres://u:p@localhost/db").unwrap();
    FederationBackend::new(ExternalTargetRepo::new(pool))
}

#[tokio::test]
async fn refreshes_merges_and_forwards_to_external_target() {
    let url = start_upstream().await;

    let fed = backend();
    fed.refresh_from(vec![target("ext", &url)])
        .await
        .expect("refresh");

    // tools/list merges the remote tool with a prefix.
    let ctx = TenantContext::new("t1", Role::Viewer);
    let names: Vec<String> = fed.list_tools(&ctx).into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["ext_ds-a_echo"], "tools not merged/prefixed");
    assert_eq!(fed.targets(), vec!["ext"]);

    // Calling the prefixed tool forwards to the upstream and returns its result.
    let result = fed
        .call(&ctx, "ext_ds-a_echo", json!({"x": "hi"}))
        .await
        .expect("forwarded call");
    assert_eq!(result["echoed"], "ds-a_echo");
    assert_eq!(result["args"]["x"], "hi");
}

#[tokio::test]
async fn unreachable_target_is_dropped_not_fatal() {
    let fed = backend();
    // Point at a closed port: refresh must succeed but cache nothing.
    fed.refresh_from(vec![target("dead", "http://127.0.0.1:1/mcp")])
        .await
        .expect("refresh tolerates unreachable targets");
    assert_eq!(fed.cached_target_count(), 0);
    let ctx = TenantContext::new("t1", Role::Admin);
    assert!(fed.list_tools(&ctx).is_empty());
}
