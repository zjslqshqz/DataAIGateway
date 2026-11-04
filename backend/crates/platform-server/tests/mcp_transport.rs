//! t17 evidence: the mounted MCP Streamable-HTTP endpoint (BE-05) enforces JWT
//! auth. Needs no database — it starts `serve_http` on an ephemeral port and
//! talks over raw TCP.
//!
//! 2026-11-05：默认 `3001` 已切到 rmcp；本文件覆盖的是**旧 SDK 回滚实现**。
//! 默认实现的等价覆盖见 `rmcp_http.rs` / `rmcp_resources.rs`；删除旧 SDK 时一并移除。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use platform_auth::AuthService;
use platform_core::Role;
use platform_gateway::{
    serve_http, server_details, GatewayServerHandler, HttpServeOptions, JwtSdkAuthProvider,
    McpRouter,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A bind-then-drop trick to reserve an ephemeral port for `serve_http`.
fn free_addr() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

/// Start the MCP HTTP server with JWT auth (JSON responses, for testability) and
/// wait until it accepts connections.
async fn spawn_server() -> (SocketAddr, AuthService) {
    let addr = free_addr();
    let auth = AuthService::new("transport-test-secret", 3600);
    let provider = Arc::new(JwtSdkAuthProvider::new(auth.clone()));
    let handler = GatewayServerHandler::new(Arc::new(McpRouter::new(vec![])));
    let details = server_details("dataaigateway-mcp-test", "0.0.0");
    let options = HttpServeOptions::new(addr)
        .with_auth(provider)
        .with_json_response(true);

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

/// POST the MCP handshake to `/mcp`; return the response text read within a
/// short window (enough for the status line plus body).
///
/// The bundled SDK (`rust-mcp-sdk` 2.0) supports only draft protocol
/// `2026-07-28` (SEP-2575), where the handshake is `server/discover` rather
/// than `initialize`, and it requires an `Mcp-Method` header plus
/// `params._meta` carrying `io.modelcontextprotocol/protocolVersion` and
/// `io.modelcontextprotocol/clientCapabilities`.
async fn handshake(addr: SocketAddr, bearer: Option<&str>) -> String {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#;
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nMcp-Method: server/discover\r\n\
         Content-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();

    let mut buf = [0u8; 1024];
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

fn status_line(response: &str) -> &str {
    response.lines().next().unwrap_or("<no response>")
}

#[tokio::test]
async fn mcp_endpoint_without_token_is_401() {
    let (addr, _auth) = spawn_server().await;
    let response = handshake(addr, None).await;
    assert!(
        status_line(&response).contains(" 401 "),
        "expected 401, got: {}",
        status_line(&response)
    );
}

#[tokio::test]
async fn mcp_endpoint_accepts_valid_token() {
    let (addr, auth) = spawn_server().await;
    let token = auth
        .issue_token("u1", "t1", Role::Admin, vec![])
        .expect("issue token");
    let response = handshake(addr, Some(&token)).await;

    // The token is accepted: the request clears the auth gate (not 401) and an
    // HTTP response comes back from the MCP layer.
    assert!(
        !status_line(&response).contains(" 401 "),
        "valid token must pass auth; got: {}",
        status_line(&response)
    );
    assert!(
        status_line(&response).starts_with("HTTP/1.1"),
        "expected an HTTP response, got: {}",
        status_line(&response)
    );
}

/// Full protocol handshake for the protocol the SDK actually implements.
///
/// NOTE: `initialize` (the handshake of the released MCP protocol versions,
/// e.g. 2025-06-18) is answered with `404 -32601 "No handler is implemented for
/// custom requests"`, because the SDK only supports draft `2026-07-28`, where
/// `server/discover` replaces `initialize`. See `docs/interfaces.md` §6.1.
#[tokio::test]
async fn mcp_endpoint_serves_discover_handshake() {
    let (addr, auth) = spawn_server().await;
    let token = auth
        .issue_token("u1", "t1", Role::Admin, vec![])
        .expect("issue token");
    let response = handshake(addr, Some(&token)).await;

    assert!(
        status_line(&response).starts_with("HTTP/1.1 200"),
        "expected 200, got: {response}"
    );
    assert!(
        response.contains("\"result\"") && response.contains("serverInfo"),
        "expected a discover result, got body: {response}"
    );
}
