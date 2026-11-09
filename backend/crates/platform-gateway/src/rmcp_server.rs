//! rmcp 适配层（迁移第 1 期，2026-11-04）。
//!
//! 只做 `McpRouter` → rmcp `ServerHandler` 的映射与单元测试；**尚未接入 3001**，
//! 现网行为仍由 `rust-mcp-sdk` 提供。目的：在不动传输/认证的前提下，把「工具列表」
//! 与「工具调用」的语义先对齐，为后续替换降到最小改动面。

use std::sync::Arc;

use platform_core::TenantContext;
use platform_mcp_server::McpCatalog;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
        Extensions, GetPromptRequestParams, GetPromptResponse, GetPromptResult, ListPromptsResult,
        ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
        Prompt, PromptArgument, PromptMessage, ReadResourceRequestParams, ReadResourceResponse,
        ReadResourceResult, Resource, ResourceContents, ResourceTemplate, ServerCapabilities,
        ServerConfig, Tool,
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
    catalog: Option<McpCatalog>,
}

impl RmcpServer {
    pub fn new(router: Arc<McpRouter>, identity: Arc<dyn IdentitySource>) -> Self {
        Self {
            router,
            identity,
            catalog: None,
        }
    }

    /// Attach the resource / prompt catalog (interfaces §12). Additive: without
    /// one, `resources/*` and `prompts/*` stay method-not-found, as before.
    pub fn with_catalog(mut self, catalog: McpCatalog) -> Self {
        self.catalog = Some(catalog);
        self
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
    ) -> Result<CallToolResult, McpError> {
        match self.router.dispatch(name, args, tenant).await {
            // 与旧 handler 同形：结构化结果同时放进 structuredContent 与 text
            // （联邦按 structuredContent 取值，见 §18.3）。
            Ok(value) => Ok(CallToolResult::structured(value)),
            Err(err) => match err.rate_limit_data() {
                // 429: JSON-RPC error; keep the legacy fields and add the
                // structured §45 fields (`retryable` / `details`).
                Some(mut data) => {
                    if let Some(map) = data.as_object_mut() {
                        map.insert("retryable".into(), Value::Bool(true));
                        map.insert("details".into(), err.error_details());
                    }
                    Err(McpError::new(
                        ErrorCode(-32000),
                        err.to_string(),
                        Some(data),
                    ))
                }
                // Non-429: stay a tool-level error (MCP semantics); the
                // human-readable text is unchanged and the stable code rides
                // in `structuredContent.error` (interfaces §45.1).
                None => {
                    let value = serde_json::json!({
                        "error": {
                            "code": err.error_code().as_str(),
                            "retryable": err.error_code().retryable(),
                            "details": err.error_details()
                        }
                    });
                    let mut result = CallToolResult::structured_error(value);
                    result.content = vec![ContentBlock::text(err.to_string())];
                    Ok(result)
                }
            },
        }
    }

    fn tenant_from(&self, ctx: &RequestContext<RoleServer>) -> Result<TenantContext, McpError> {
        self.identity
            .tenant(&ctx.extensions)
            .ok_or_else(|| McpError::invalid_request("missing tenant identity", None))
    }
}

fn map_resource(spec: platform_mcp_server::ResourceSpec) -> Resource {
    Resource::new(spec.uri, spec.name)
        .with_description(spec.description)
        .with_mime_type(spec.mime_type)
}

fn map_template(spec: platform_mcp_server::ResourceSpec) -> ResourceTemplate {
    ResourceTemplate::new(spec.uri, spec.name)
        .with_description(spec.description)
        .with_mime_type(spec.mime_type)
}

fn map_prompt(spec: platform_mcp_server::PromptSpec) -> Prompt {
    let arguments = spec
        .arguments
        .into_iter()
        .map(|argument| {
            PromptArgument::new(argument.name)
                .with_description(argument.description)
                .with_required(argument.required)
        })
        .collect();
    Prompt::new(spec.name, Some(spec.description), Some(arguments))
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
            .await?
            .into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let tenant = self.tenant_from(&context)?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("catalog unavailable", None))?;
        let items = catalog
            .list_resources(&tenant)
            .into_iter()
            .map(map_resource)
            .collect();
        Ok(ListResourcesResult::with_all_items(items))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let tenant = self.tenant_from(&context)?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("catalog unavailable", None))?;
        let items = catalog
            .list_templates(&tenant)
            .into_iter()
            .map(map_template)
            .collect();
        Ok(ListResourceTemplatesResult::with_all_items(items))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let tenant = self.tenant_from(&context)?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("catalog unavailable", None))?;
        let body = catalog
            .read(&tenant, &request.uri)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let contents = ResourceContents::text(body.text, body.uri).with_mime_type(body.mime_type);
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        let _tenant = self.tenant_from(&context)?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("catalog unavailable", None))?;
        let items = catalog.list_prompts().into_iter().map(map_prompt).collect();
        Ok(ListPromptsResult::with_all_items(items))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let tenant = self.tenant_from(&context)?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("catalog unavailable", None))?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        let body = catalog
            .render_prompt(&tenant, &request.name, &args)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let messages = body
            .messages
            .into_iter()
            .map(|message| {
                let role = if message.role == "assistant" {
                    rmcp::model::Role::Assistant
                } else {
                    rmcp::model::Role::User
                };
                PromptMessage::new_text(role, message.text)
            })
            .collect();
        Ok(GetPromptResult::new(messages).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use platform_core::{PlatformError, Role};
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
            if tool == "ds_limited" {
                return Err(GatewayError::RateLimited {
                    target: "ds".into(),
                    retry_after_secs: 2,
                });
            }
            if tool == "ds_bad" {
                return Err(GatewayError::Platform(PlatformError::ToolNotFound(
                    "ds_bad".into(),
                )));
            }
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
    fn maps_catalog_resource_and_prompt() {
        use platform_mcp_server::{
            PromptArgument as CatalogPromptArgument, PromptSpec, ResourceSpec,
        };

        let resource = map_resource(ResourceSpec {
            uri: "db://ds/schemas".into(),
            name: "ds/schemas".into(),
            description: "schemas".into(),
            mime_type: "application/json".into(),
        });
        assert_eq!(resource.uri, "db://ds/schemas");
        assert_eq!(resource.mime_type.as_deref(), Some("application/json"));

        let prompt = map_prompt(PromptSpec {
            name: "analyze_table".into(),
            description: "analyze".into(),
            arguments: vec![CatalogPromptArgument {
                name: "datasource_id".into(),
                description: "target".into(),
                required: true,
            }],
        });
        assert_eq!(prompt.name, "analyze_table");
        assert_eq!(prompt.arguments.as_ref().map(Vec::len), Some(1));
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
    async fn rate_limit_errors_carry_json_rpc_data() {
        let s = server();
        let tenant = TenantContext::new("t1", Role::Admin);
        let err = s
            .call_for(&tenant, "ds_limited", json!({}))
            .await
            .unwrap_err();
        let data = err.data.expect("429 data");
        assert_eq!(data["retry_after_secs"], 2);
        assert_eq!(data["code"], "rate_limited");
        assert_eq!(data["retryable"], true);
        assert_eq!(data["details"]["retry_after_secs"], 2);
    }

    #[tokio::test]
    async fn non_429_errors_stay_tool_results_with_structured_error() {
        let s = server();
        let tenant = TenantContext::new("t1", Role::Admin);
        let out = s
            .call_for(&tenant, "ds_bad", json!({}))
            .await
            .expect("tool-level error is still an Ok result");
        assert_eq!(out.is_error, Some(true));
        let structured = out.structured_content.expect("structured error");
        assert_eq!(structured["error"]["code"], "tool_not_found");
        assert_eq!(structured["error"]["retryable"], false);
        assert_eq!(structured["error"]["details"]["tool"], "ds_bad");
        let text = out
            .content
            .iter()
            .filter_map(|content| content.as_text())
            .map(|text| text.text.clone())
            .collect::<String>();
        assert!(text.contains("ds_bad"), "unexpected text: {text}");
    }

    #[tokio::test]
    async fn dispatches_through_the_shared_router() {
        let s = server();
        let tenant = TenantContext::new("t1", Role::Admin);
        let out = s
            .call_for(&tenant, "ds_echo", json!({"x":"hi"}))
            .await
            .unwrap();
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
