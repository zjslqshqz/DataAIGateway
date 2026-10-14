//! Stdio MCP transport (BE-05).
//!
//! Runs the SDK's stdio runtime with the gateway handler. The local transport
//! is trusted, so the handler is built with a fixed tenant (see
//! [`crate::handler::GatewayServerHandler::with_fallback`]).

use rust_mcp_sdk::error::SdkResult;
use rust_mcp_sdk::mcp_server::{server_runtime, McpServerOptions};
use rust_mcp_sdk::{
    McpServer, ServerDetails, StdioTransport, ToMcpServerHandler, TransportOptions,
};

use crate::handler::GatewayServerHandler;

/// Serve MCP over stdio until the client disconnects.
pub async fn serve_stdio(
    handler: GatewayServerHandler,
    server_details: ServerDetails,
) -> SdkResult<()> {
    let transport = StdioTransport::new(TransportOptions::default())?;
    let server = server_runtime::create_server(McpServerOptions {
        transport,
        handler: handler.to_mcp_server_handler(),
        server_details,
        message_observer: None,
    });
    server.start().await
}
