//! Streamable-HTTP MCP transport (BE-05).
//!
//! Uses the SDK's built-in Axum/Hyper server (`rust-mcp-axum`), bound to the
//! configured `mcp.http_addr` (its own listener, port 3001 by default —
//! `docs/interfaces.md` §6). Attach a [`rust_mcp_sdk::auth::AuthProvider`] to
//! authenticate callers; the handler then sees the per-session `AuthInfo`.

use std::net::SocketAddr;
use std::sync::Arc;

use rust_mcp_axum::{create_axum_server, AxumServerOptions};
use rust_mcp_sdk::auth::AuthProvider;
use rust_mcp_sdk::error::SdkResult;
use rust_mcp_sdk::{ServerDetails, ToMcpServerHandler};

use crate::handler::GatewayServerHandler;

/// Options for the HTTP transport.
pub struct HttpServeOptions {
    /// Bind address (`mcp.http_addr`).
    pub addr: SocketAddr,
    /// Optional bearer-token auth provider (JWT).
    pub auth: Option<Arc<dyn AuthProvider>>,
    /// Return JSON responses instead of an SSE stream (useful for simple
    /// request/response clients and tests).
    pub json_response: bool,
}

impl HttpServeOptions {
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            auth: None,
            json_response: false,
        }
    }

    pub fn with_auth(mut self, auth: Arc<dyn AuthProvider>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Prefer plain JSON responses over SSE streams.
    pub fn with_json_response(mut self, json_response: bool) -> Self {
        self.json_response = json_response;
        self
    }
}

/// Serve MCP over Streamable HTTP until the process stops.
pub async fn serve_http(
    handler: GatewayServerHandler,
    server_details: ServerDetails,
    options: HttpServeOptions,
) -> SdkResult<()> {
    let axum_options = AxumServerOptions {
        host: options.addr.ip().to_string(),
        port: options.addr.port(),
        auth: options.auth,
        enable_json_response: Some(options.json_response),
        ..Default::default()
    };
    let server = create_axum_server(
        server_details,
        handler.to_mcp_server_handler(),
        axum_options,
    );
    server.start().await
}
