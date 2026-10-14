//! Smoke test: the MCP Streamable-HTTP transport must actually bind and accept
//! connections (BE-05). Regression guard for "listener never came up".

use std::sync::Arc;
use std::time::Duration;

use platform_auth::AuthService;
use platform_gateway::{
    serve_http, server_details, GatewayServerHandler, HttpServeOptions, JwtSdkAuthProvider,
    McpRouter,
};

async fn assert_binds(bind: &str, with_auth: bool) {
    let addr: std::net::SocketAddr = bind.parse().unwrap();
    let router = Arc::new(McpRouter::new(vec![]));
    let handler = GatewayServerHandler::new(router);
    let details = server_details("smoke-server", "0.0.0.1");

    let mut options = HttpServeOptions::new(addr);
    if with_auth {
        let service = AuthService::new(b"smoke-secret", 3600);
        options = options.with_auth(Arc::new(JwtSdkAuthProvider::new(service)));
    }

    tokio::spawn(async move {
        if let Err(e) = serve_http(handler, details, options).await {
            eprintln!("serve_http stopped with error: {e}");
        }
    });

    let probe: std::net::SocketAddr = if addr.ip().is_unspecified() {
        format!("127.0.0.1:{}", addr.port()).parse().unwrap()
    } else {
        addr
    };
    let mut bound = false;
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(probe).await.is_ok() {
            bound = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        bound,
        "MCP HTTP listener never bound on {bind} (with_auth={with_auth})"
    );
}

#[tokio::test]
async fn binds_loopback() {
    assert_binds("127.0.0.1:39097", false).await;
}

#[tokio::test]
async fn binds_wildcard() {
    assert_binds("0.0.0.0:39096", false).await;
}

#[tokio::test]
async fn binds_with_auth() {
    assert_binds("0.0.0.0:39095", true).await;
}
