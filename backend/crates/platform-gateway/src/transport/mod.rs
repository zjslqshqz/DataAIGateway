//! MCP transport selection (BE-05).
//!
//! The concrete runtimes (stdio loop, Hyper Streamable-HTTP server) are wired in
//! `handler.rs` / the `platform-server` binary; this module only models the
//! choice so configuration and tests can reason about it.

pub mod http;
pub mod stdio;

use std::net::SocketAddr;

use platform_core::PlatformError;
use rust_mcp_sdk::schema::{
    Implementation, ServerCapabilities, ServerCapabilitiesPrompts, ServerCapabilitiesResources,
    ServerCapabilitiesTools,
};
use rust_mcp_sdk::ServerDetails;

/// Server identity/capabilities advertised to MCP clients. Advertises the
/// `tools`, `resources` and `prompts` capabilities (the first two with
/// `listChanged`) since the tool/resource set follows the data sources.
pub fn server_details(name: impl Into<String>, version: impl Into<String>) -> ServerDetails {
    ServerDetails {
        server_info: Implementation {
            name: name.into(),
            version: version.into(),
            title: Some("DataAIGateway MCP Gateway".into()),
            description: Some("Database access exposed as MCP tools, resources and prompts".into()),
            icons: Vec::new(),
            website_url: None,
        },
        capabilities: ServerCapabilities {
            tools: Some(ServerCapabilitiesTools {
                list_changed: Some(true),
            }),
            resources: Some(ServerCapabilitiesResources {
                list_changed: Some(true),
                subscribe: Some(false),
            }),
            prompts: Some(ServerCapabilitiesPrompts {
                list_changed: Some(true),
            }),
            ..Default::default()
        },
        instructions: None,
        meta: None,
    }
}

/// How the gateway exposes MCP to clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportType {
    /// Local process transport for CLI / desktop agents.
    Stdio,
    /// Streamable HTTP, served by the SDK's built-in Hyper server.
    Http { addr: SocketAddr },
}

impl TransportType {
    /// Build an HTTP transport from a `host:port` string, validating it.
    pub fn http(addr: &str) -> Result<Self, PlatformError> {
        let addr = addr.parse::<SocketAddr>().map_err(|e| {
            PlatformError::Config(format!(
                "mcp.http_addr `{addr}` is not a valid socket address: {e}"
            ))
        })?;
        Ok(TransportType::Http { addr })
    }

    pub fn is_stdio(&self) -> bool {
        matches!(self, TransportType::Stdio)
    }

    pub fn is_http(&self) -> bool {
        matches!(self, TransportType::Http { .. })
    }

    /// The bind address for HTTP transports.
    pub fn addr(&self) -> Option<SocketAddr> {
        match self {
            TransportType::Http { addr } => Some(*addr),
            TransportType::Stdio => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_addr() {
        let t = TransportType::http("0.0.0.0:3001").unwrap();
        assert!(t.is_http());
        assert_eq!(t.addr().unwrap().port(), 3001);
    }

    #[test]
    fn rejects_bad_addr() {
        assert!(TransportType::http("not-an-addr").is_err());
    }

    #[test]
    fn stdio_has_no_addr() {
        assert!(TransportType::Stdio.is_stdio());
        assert!(TransportType::Stdio.addr().is_none());
    }

    #[test]
    fn advertises_tools_resources_and_prompts() {
        let details = server_details("test", "0.0.0");
        assert!(details.capabilities.tools.is_some());
        assert!(details.capabilities.resources.is_some());
        assert!(details.capabilities.prompts.is_some());
    }
}
