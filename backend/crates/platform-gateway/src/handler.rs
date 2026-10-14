//! MCP `ServerHandler` for the gateway (BE-05).
//!
//! Delegates `tools/list` and `tools/call` to the [`McpRouter`] (which in turn
//! fans out to the data-source backend). The caller's tenant identity is taken
//! from the SDK's per-session `AuthInfo` (populated by
//! [`crate::middleware::sdk_auth::JwtSdkAuthProvider`]); on transports without
//! auth (stdio) a configured fallback context is used instead.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use rust_mcp_sdk::mcp_server::ServerHandler;
use rust_mcp_sdk::schema::{
    CallToolError, CallToolRequestParams, CallToolResult, ContentBlock, ListToolsResult,
    ListToolsResultCacheScope, PaginatedRequestParams, RpcError, ServerResult, TextContent, Tool,
    ToolInputSchema,
};
use rust_mcp_sdk::{McpServer, RequestContext};
use serde_json::Value;

use platform_core::TenantContext;

use crate::error::GatewayError;
use crate::middleware::sdk_auth::JwtSdkAuthProvider;
use crate::router::{McpRouter, ToolDescriptor};

/// The MCP result-type marker for a final (non-streamed) result.
const RESULT_TYPE_COMPLETE: &str = "complete";

/// Serves the platform's tools over MCP.
pub struct GatewayServerHandler {
    router: Arc<McpRouter>,
    /// Used when the transport carries no auth (stdio). `None` means an
    /// unauthenticated request is rejected.
    fallback_tenant: Option<TenantContext>,
}

impl GatewayServerHandler {
    /// Build a handler with no fallback (every request must be authenticated).
    pub fn new(router: Arc<McpRouter>) -> Self {
        Self {
            router,
            fallback_tenant: None,
        }
    }

    /// Build a handler for a trusted transport (stdio) with a fixed tenant.
    pub fn with_fallback(router: Arc<McpRouter>, tenant: TenantContext) -> Self {
        Self {
            router,
            fallback_tenant: Some(tenant),
        }
    }

    /// Resolve the caller's tenant from the session `AuthInfo`, else the fallback.
    async fn tenant(&self, runtime: &Arc<dyn McpServer>) -> Result<TenantContext, GatewayError> {
        if let Some(info) = runtime.auth_info_cloned().await {
            if let Some(parts) = JwtSdkAuthProvider::tenant_from_auth_info(&info) {
                return Ok(parts.into());
            }
        }
        self.fallback_tenant
            .clone()
            .ok_or(GatewayError::Unauthorized)
    }
}

fn to_input_schema(schema: Value) -> ToolInputSchema {
    // `ToolInputSchema` fixes `type: "object"`; the rest of the JSON schema
    // (properties/required/…) rides along as the flattened `extra` object.
    let mut extra = match schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    extra.remove("type");
    let extra = if extra.is_empty() { None } else { Some(extra) };
    ToolInputSchema::new(None, extra)
}

fn to_tool(descriptor: ToolDescriptor) -> Tool {
    Tool {
        annotations: None,
        description: Some(descriptor.description),
        icons: Vec::new(),
        input_schema: to_input_schema(descriptor.input_schema),
        meta: None,
        name: descriptor.name,
        output_schema: None,
        title: None,
    }
}

fn tool_result(value: Value) -> CallToolResult {
    CallToolResult {
        content: vec![ContentBlock::TextContent(TextContent::new(
            value.to_string(),
            None,
            None,
        ))],
        is_error: None,
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        structured_content: Some(value),
    }
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult {
        content: vec![ContentBlock::TextContent(TextContent::new(
            message.into(),
            None,
            None,
        ))],
        is_error: Some(true),
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        structured_content: None,
    }
}

fn list_tools_result(tools: Vec<Tool>) -> ListToolsResult {
    ListToolsResult {
        cache_scope: ListToolsResultCacheScope::Private,
        meta: None,
        next_cursor: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        tools,
        ttl_ms: 0,
    }
}

#[async_trait]
impl ServerHandler for GatewayServerHandler {
    async fn handle_list_tools_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ListToolsResult, RpcError> {
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let tools = self
            .router
            .list_tools(&tenant)
            .into_iter()
            .map(to_tool)
            .collect();
        metrics::counter!(
            "platform_mcp_requests_total",
            "method" => "tools/list",
            "outcome" => "ok"
        )
        .increment(1);
        Ok(list_tools_result(tools))
    }

    async fn handle_call_tool_request(
        &self,
        params: CallToolRequestParams,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, CallToolError> {
        let tenant = match self.tenant(&runtime).await {
            Ok(tenant) => tenant,
            Err(e) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "outcome" => "unauthorized"
                )
                .increment(1);
                return Ok(ServerResult::CallToolResult(tool_error(e.to_string())));
            }
        };
        let args = Value::Object(params.arguments.unwrap_or_default());
        let started = Instant::now();
        let result = match self.router.dispatch(&params.name, args, &tenant).await {
            Ok(value) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "tool" => params.name.clone(),
                    "outcome" => "ok"
                )
                .increment(1);
                tool_result(value)
            }
            Err(e) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "tool" => params.name.clone(),
                    "outcome" => "error"
                )
                .increment(1);
                tool_error(e.to_string())
            }
        };
        metrics::histogram!(
            "platform_mcp_request_duration_seconds",
            "method" => "tools/call",
            "tool" => params.name.clone()
        )
        .record(started.elapsed().as_secs_f64());
        Ok(ServerResult::CallToolResult(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    #[test]
    fn to_input_schema_strips_type_and_keeps_object() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"schema": {"type": "string"}},
            "required": ["schema"]
        });
        let out = to_input_schema(schema);
        assert_eq!(out.type_(), "object");
        let extra = out.extra.as_ref().expect("properties kept");
        assert!(extra.contains_key("properties"));
        assert!(extra.contains_key("required"));
        assert!(!extra.contains_key("type"));
    }

    #[test]
    fn to_input_schema_handles_empty_object() {
        let out = to_input_schema(serde_json::json!({"type": "object"}));
        assert!(out.extra.is_none());
    }

    #[test]
    fn to_tool_maps_fields() {
        let d = ToolDescriptor::new(
            "prod-pg_list_tables",
            "list tables",
            serde_json::json!({"type": "object"}),
        );
        let t = to_tool(d);
        assert_eq!(t.name, "prod-pg_list_tables");
        assert_eq!(t.description.as_deref(), Some("list tables"));
        assert_eq!(t.input_schema.type_(), "object");
    }

    #[test]
    fn tool_result_is_not_error_and_has_structured_content() {
        let r = tool_result(serde_json::json!({"rows": 1}));
        assert_eq!(r.is_error, None);
        assert!(r.structured_content.is_some());
        assert_eq!(r.content.len(), 1);
    }

    #[test]
    fn tool_error_sets_is_error() {
        let r = tool_error("boom");
        assert_eq!(r.is_error, Some(true));
        assert!(r.structured_content.is_none());
    }

    #[test]
    fn list_tools_result_uses_private_cache_scope() {
        let r = list_tools_result(Vec::new());
        assert_eq!(r.cache_scope, ListToolsResultCacheScope::Private);
        assert!(r.tools.is_empty());
    }

    #[test]
    fn fallback_tenant_is_used_when_configured() {
        let router = Arc::new(McpRouter::new(vec!["ds-a".into()]));
        let handler =
            GatewayServerHandler::with_fallback(router, TenantContext::new("t1", Role::Admin));
        assert!(handler.fallback_tenant.is_some());
    }
}
