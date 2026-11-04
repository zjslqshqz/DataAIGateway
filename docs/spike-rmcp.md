# Spike：rmcp 3.x 兼容 2025-06-18（2026-11-04）

> 目的：在**不改主线**的前提下验证迁移官方 `rmcp` 是否可行，回答三个问题。
> 结论：**三项全部通过**；迁移可行，但有两处必须处理的兼容性/安全点（见 §3）。
> 环境：`rmcp 3.8.0` + `rust 1.94`，独立 spike crate（已删除，不随仓库交付），curl 直打 `POST /mcp`。

## 1. 验证结果

| # | 问题 | 结论 | 证据 |
|---|---|---|---|
| 1 | rmcp 能否挂现有认证（JWT + API Key 每请求查库） | ✅ 可行：用 axum 中间件校验后把身份写进 request extensions，handler 通过 `RequestContext.extensions` 取 `http::request::Parts` 再取自定义 `Identity` | 用 tenant-a 建会话、用 tenant-b 调 `whoami`，返回 **tenant-b**（逐请求身份，非会话绑定） |
| 2 | 2025-06-18 客户端能否握手/列工具/调用 | ✅ 全通 | `initialize` 回 `protocolVersion: 2025-06-18` + `mcp-session-id`；`notifications/initialized` → **202**；`tools/list` 返回两个工具；`tools/call` 正常 |
| 3 | 现有 3 个按 2026-07-28 写死的测试要改多少 | ⚠️ 中等：请求构造器要加头/加会话，断言要改；不是重写 | 见 §4 |

## 2. 实测片段

```text
# initialize（2025-06-18）
HTTP/1.1 200
mcp-session-id: 431bd8c4-…
data: {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18",
      "capabilities":{"tools":{}},"serverInfo":{"name":"rmcp-spike","version":"0.0.0"}}}

# tools/call whoami（初始化用 tenant-a，调用用 tenant-b）
data: {"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"tenant-b"}],"isError":false}}
```

## 3. 迁移必须处理的两点

### 3.1 `2026-07-28` 的请求比现状更严格（**会回归**）

rmcp 要求 **`MCP-Protocol-Version` 头 + `_meta.protocolVersion` 同时存在**：

| 请求 | rmcp 结果 |
|---|---|
| 只有 `_meta`，无头 | `-32020 request _meta protocolVersion requires MCP-Protocol-Version header` |
| 只有头，无 `_meta` | `-32602 request _meta is missing …` |
| 两者都有 | 正常 |

现状（`rust-mcp-sdk` 2.0）只要求 `Mcp-Method` + `_meta`。**若直接换 rmcp，现有 2026 客户端会 400。**
→ 迁移时在入口加一层**补头中间件**：读 `_meta.protocolVersion`，缺失时补 `MCP-Protocol-Version`；对外契约不变。

### 3.2 旧版会话是**有状态**的，身份必须钉住

`2025-06-18` 有 `mcp-session-id`；spike 证实身份是**逐请求**读取的（同一会话换成 tenant-b 的 token 也能生效）。多租户网关必须：

- 在会话建立时记录首个 `TenantContext`；
- 后续请求凭据不一致 → 401/403，防止拿 A 的会话 ID 用 B 的 token 串租户。

## 4. 对现有测试的影响

| 文件 | 改动 |
|---|---|
| `platform-server/tests/mcp_transport.rs` | 请求构造加 `MCP-Protocol-Version`（2026 分支）；新增 2025 分支：`initialize` → 取 `mcp-session-id` → `initialized` → 调工具 |
| `platform-gateway/tests/mcp_http.rs` | `post_jsonrpc` 增加版本/会话参数；`accept` 仍是 SSE；期望的错误码不再含 `-32022` |
| `platform-gateway/tests/mcp_resources_http.rs` | 同上；`resources/read` 在 2025 下需会话头 |

其余：工具 schema 由 `schemars` 生成（JSON Schema 2020-12），与现在手写 `tools.rs` 的形状不同，需核对 `outputSchema` 断言。

## 5. 迁移面（供下一步排期）

| 模块 | 现状 | rmcp 后 |
|---|---|---|
| `handler.rs`（747 行） | 6 个 `handle_*` | 保持手写 `ServerHandler`（动态工具需覆写 `list_tools`/`call_tool`，宏只适合静态工具） |
| `sdk_auth.rs`（374 行） | `AuthProvider` trait | **删除**，改为 axum 中间件 + `Parts.extensions`（已验证） |
| `transport/http.rs`（69 行） | `serve_http` | `StreamableHttpService::new` + `axum::serve` |
| `federation.rs`（863 行） | client feature | rmcp client（注意 3.1 的头部要求同样适用于出站） |
| 测试 | 3 个文件 | 见 §4 |

## 6. 风险

- **响应默认是 SSE 帧**（`data:` + `retry`）；需要纯 JSON 时用 `StreamableHttpServerConfig::with_json_response(true)`，但会改变现有测试断言与部分客户端行为。
- 动态工具（`<datasource>_<tool>`）须走手写 `ServerHandler`，不能用 `#[tool]` 宏；spike 只验证了宏路径 + 身份注入，动态列表需在迁移首个 PR 里落地。
- `rmcp` 迭代快（3.8.0），API 可能变动；迁移后建议锁定次版本。

## 7. 结论与下一步

1. 迁移可行，认证不需要 SDK 钩子（中间件 + Extensions）。
2. 契约先改：`interfaces.md §6.1` 已更新为「迁移 rmcp、兼容 2025-06-18」并写明 3.1/3.2 两条兼容性与安全要求。
3. 代码分三步：① 引入 rmcp + 补头中间件 + 手写 `ServerHandler`（保留现有工具语义）；② 认证/会话钉租户；③ 测试参数化（2025/2026 双分支）+ 联邦客户端迁移。