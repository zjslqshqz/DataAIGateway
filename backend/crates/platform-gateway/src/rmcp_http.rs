//! rmcp Streamable HTTP 装配（迁移第 1 期，2026-11-04）。
//!
//! 两个与现网兼容相关的中间件：
//! 1. **认证**：Bearer → `TenantContext`，写进 request extensions（rmcp 经 HTTP Parts 暴露给 handler）；
//! 2. **补头**：rmcp 要求 `2026-07-28` 同时带 `MCP-Protocol-Version` 头与 `_meta.protocolVersion`，
//!    现网客户端只带后者——这里按 `_meta` 自动补头，保证零改动。
//!
//! 本模块只负责「组装一个可跑的 rmcp HTTP 服务」；**尚未接入 `platform-server` 的 3001/3002**。

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;

use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::header::HeaderName,
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use platform_core::TenantContext;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use serde_json::Value;

use crate::rmcp_server::{IdentitySource, RmcpServer};

/// `Bearer` 令牌 → 调用者身份；生产实现见 `middleware::mcp_auth::CompositeMcpAuth`。
#[async_trait::async_trait]
pub trait TenantResolver: Send + Sync {
    async fn resolve(&self, token: &str) -> Option<TenantContext>;
}

/// 中间件注入的调用者身份（handler 侧通过 `Parts.extensions` 读取）。
#[derive(Clone, Debug)]
pub struct TenantIdentity(pub TenantContext);

/// 从 HTTP `Parts` 里取中间件注入的身份（rmcp 把请求 Parts 放进 `RequestContext.extensions`）。
#[derive(Clone, Copy, Default)]
pub struct PartsIdentity;

impl IdentitySource for PartsIdentity {
    fn tenant(&self, ext: &rmcp::model::Extensions) -> Option<TenantContext> {
        ext.get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<TenantIdentity>())
            .map(|identity| identity.0.clone())
    }
}

/// 认证中间件：`Authorization: Bearer <token>` → `TenantIdentity`。
pub async fn auth_layer(
    resolver: Arc<dyn TenantResolver>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let resolved = match token {
        Some(token) => resolver.resolve(token).await,
        None => None,
    };
    match resolved {
        Some(ctx) => {
            req.extensions_mut().insert(TenantIdentity(ctx));
            next.run(req).await
        }
        None => axum::http::StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// 2025 会话 → 首次出现的身份。会话建立后凭据不得改变（interfaces §6.1）。
#[derive(Default)]
pub struct SessionTenants {
    inner: DashMap<String, (TenantContext, Instant)>,
}

impl SessionTenants {
    fn bind(&self, session_id: &str, ctx: TenantContext) {
        self.inner
            .insert(session_id.to_string(), (ctx, Instant::now()));
        self.prune();
    }

    fn bound(&self, session_id: &str) -> Option<TenantContext> {
        self.inner.get(session_id).map(|entry| entry.0.clone())
    }

    fn prune(&self) {
        if self.inner.len() < 1024 {
            return;
        }
        let now = Instant::now();
        self.inner
            .retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(3600));
    }
}

/// 会话钉租户中间件：同一 `mcp-session-id` 只允许首次建立时的身份。
///
/// 顺序在认证之后（能读到 `TenantIdentity`），在 rmcp 服务之前；
/// `initialize` 的响应头里生成 session id 时写入绑定。
async fn session_tenant_pin(store: Arc<SessionTenants>, req: Request, next: Next) -> Response {
    let tenant = req
        .extensions()
        .get::<TenantIdentity>()
        .map(|identity| identity.0.clone());
    let incoming = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    if let (Some(session_id), Some(current)) = (&incoming, &tenant) {
        if let Some(bound) = store.bound(session_id) {
            if bound.tenant_id != current.tenant_id || bound.role != current.role {
                return axum::http::StatusCode::FORBIDDEN.into_response();
            }
        }
    }

    let response = next.run(req).await;
    if let Some(current) = tenant {
        if let Some(session_id) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            store.bind(session_id, current);
        }
    }
    response
}

/// 补头中间件：缺 `MCP-Protocol-Version` 时从 `_meta.protocolVersion` 复制。
///
/// 只读取 JSON body 的 `_meta`，请求体上限 2 MiB；解析失败或没有该字段时原样放行。
pub async fn protocol_version_shim(req: Request, next: Next) -> Response {
    const HDR: HeaderName = HeaderName::from_static("mcp-protocol-version");
    if req.headers().contains_key(&HDR) {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match to_bytes(body, 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return axum::http::StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let version = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
        v.get("params")
            .and_then(|p| p.get("_meta"))
            .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
            .and_then(|x| x.as_str())
            .map(str::to_owned)
    });
    let mut req = Request::from_parts(parts, Body::from(bytes));
    if let Some(version) = version {
        if let Ok(v) = axum::http::HeaderValue::from_str(&version) {
            req.headers_mut().insert(HDR, v);
        }
    }
    next.run(req).await
}

/// 组装 rmcp Streamable HTTP 路由（`/mcp`）。
///
/// `allowed_hosts` 是 rmcp 的 DNS-rebinding 白名单（§6.1 第 4 条）：默认只有 loopback，
/// 反代 / 自定义域名部署必须把真实 `Host` 传进来，否则请求返回 403。
pub fn build_router(
    server: RmcpServer,
    resolver: Arc<dyn TenantResolver>,
    allowed_hosts: Vec<String>,
) -> Router {
    let config = StreamableHttpServerConfig::default().with_allowed_hosts(allowed_hosts);
    let service: StreamableHttpService<RmcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            LocalSessionManager::default().into(),
            config,
        );
    let sessions: Arc<SessionTenants> = Arc::new(SessionTenants::default());
    Router::new()
        .nest_service("/mcp", service)
        // 由内到外：补头 → 会话钉租户 → 认证（未授权请求不读 body）。
        .layer(axum::middleware::from_fn(protocol_version_shim))
        .layer(axum::middleware::from_fn(move |req, next| {
            session_tenant_pin(sessions.clone(), req, next)
        }))
        .layer(axum::middleware::from_fn(move |req, next| {
            auth_layer(resolver.clone(), req, next)
        }))
}
