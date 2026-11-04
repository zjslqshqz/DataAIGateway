//! rmcp 适配层（迁移第 1 期，2026-11-04）。
//!
//! 只做 `McpRouter` → rmcp `ServerHandler` 的映射与单元测试；**尚未接入 3001**，
//! 现网行为仍由 `rust-mcp-sdk` 提供。目的：在不动传输/认证的前提下，把「工具列表」
//! 与「工具调用」的语义先对齐，为后续替换降到最小改动面。

use std::sync::Arc;

use platform_core::TenantContext;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Extensions,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    ErrorData as McpError, RoleServer, ServerHandler,
};
use serde_json::{Map, Value};

use crate::router::McpRouter;

/// Resolve the caller identity from the HTTP request extensions.
///
/// rmcp 没有内置的 Bearer 校验钩子；迁移时由 axum 中间件把身份放进 extensions，
/// 这里负责取出来（`docs/spike-rmcp.md` §1 已验证该路径可用）。
pub trait IdentitySource: Send + Sync {
    fn tenant(&self, extensions: &Extensions) -> Option<TenantContext>;
}

/// `McpRouter` 的 rmcp `ServerHandler` 适配器。
#[derive(Clone)]
pub struct RmcpServer {
    router: Arc<McpRouter>,
    identity: Arc<dyn IdentitySource>,
}

impl RmcpServer {
    pub fn new(router: Arc<McpRouter>, identity: Arc<dyn IdentitySource>) -> Self {
        Self { router, identity }
    }

    /// Map the router-visible tools to rmcp `Tool` (schema stays JSON Schema 2020-12).
    pub fn tools_for(&self, tenant: &TenantContext) -> Vec<Tool> {
        self.router
            .list_tools(tenant)
            .into_iter()
            .map(|d| {
                let input = match d.input_schema {
                    Value::Object(map) => map,
                    _ => Map::new(),
                };
                let mut tool = Tool::new(d.name, d.description, Arc::new(input));
                if let Some(Value::Object(out)) = d.output_schema {
                    tool = tool.with_raw_output_schema(Arc::new(out));
                }
                tool
            })
            .collect()
    }

    /// Dispatch one tool call through the shared router (governor / masks / audit included).
    pub async fn call_for(
        &self,
        tenant: &TenantContext,
        name: &str,
        args: Value,
    ) -> CallToolResult {
        match self.router.dispatch(name, args, tenant).await {
            // 与现有 handler 一致：成功时把结构化结果放在 text 里（后续补 structuredContent）。
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(err) => CallToolResult::error(vec![ContentBlock::text(err.to_string())]),
        }
    }

    fn tenant_from(&self, ctx: &RequestContext<RoleServer>) -> Result<TenantContext, McpError> {
        self.identity
            .tenant(&ctx.extensions)
            .ok_or_else(|| McpError::invalid_request("missing tenant identity", None))
    }
}

impl ServerHandler for RmcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tenant = self.tenant_from(&context)?;
        Ok(ListToolsResult::with_all_items(self.tools_for(&tenant)))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let tenant = self.tenant_from(&context)?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        Ok(self
            .call_for(&tenant, request.name.as_ref(), args)
            .await
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use platform_core::Role;
    use serde_json::json;

    use crate::error::GatewayError;
    use crate::router::{ToolBackend, ToolDescriptor};

    struct FakeBackend;

    #[async_trait]
    impl ToolBackend for FakeBackend {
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
            _ctx: &TenantContext,
            tool: &str,
            args: Value,
        ) -> Result<Value, GatewayError> {
            Ok(json!({"tool": tool, "args": args}))
        }
    }

    struct Fixed(TenantContext);

    impl IdentitySource for Fixed {
        fn tenant(&self, _ext: &Extensions) -> Option<TenantContext> {
            Some(self.0.clone())
        }
    }

    fn server() -> RmcpServer {
        let router = McpRouter::with_backend(vec!["ds".into()], Arc::new(FakeBackend));
        RmcpServer::new(
            Arc::new(router),
            Arc::new(Fixed(TenantContext::new("t1", Role::Admin))),
        )
    }

    #[test]
    fn maps_router_tools_to_rmcp_tools() {
        let s = server();
        let tenant = TenantContext::new("t1", Role::Admin);
        let tools = s.tools_for(&tenant);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "ds_echo");
        assert_eq!(tools[0].description.as_deref(), Some("echo args"));
    }

    #[tokio::test]
    async fn dispatches_through_the_shared_router() {
        let s = server();
        let tenant = TenantContext::new("t1", Role::Admin);
        let out = s.call_for(&tenant, "ds_echo", json!({"x":"hi"})).await;
        assert_eq!(out.is_error, Some(false));
        let text = out
            .content
            .iter()
            .filter_map(|c| c.as_text())
            .map(|t| t.text.clone())
            .collect::<String>();
        assert!(text.contains("ds_echo"), "unexpected: {text}");
        assert!(text.contains("hi"), "unexpected: {text}");
    }
}
