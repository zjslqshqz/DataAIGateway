# 结构化错误码迁移指南（B3-03 / v0.1.0）

> 适用：管理 API（REST）与 MCP 客户端。契约：`docs/interfaces.md §45`。
> 性质：**additive Phase 1**。顶层 `code` / `message` / HTTP 状态码不变；新增结构化错误对象。

## 1. 改了什么

| 面 | 旧 | 新 |
|---|---|---|
| REST 失败 | `data: null`，只能看 `message` | `data.error.{code,message,retryable,details}` |
| MCP 429 | JSON-RPC `error.data` 只有 `code` + 429 字段 | 另加 `retryable` / `details`；旧字段保留 |
| MCP 非 429 | `CallToolResult.isError=true` + 文本 | 文本与 `isError` 不变，另加 `structuredContent.error.{code,retryable,details}` |

`message` 仍然可用，但**不再承诺稳定**；程序判断一律使用业务码。

## 2. 读取位置

```ts
// REST
const code = error.response?.data?.data?.error?.code

// MCP 非 429：tool result
const code = result.structuredContent?.error?.code

// MCP 429：JSON-RPC error
const code = rpcError.data?.code
```

旧服务 / 旧网关没有这些字段时，回退到 HTTP 状态或 `message`；迁移期建议保留这条兜底。

## 3. 业务码

完整词表与 details 见 `interfaces.md §45.2`（19 个码）。高频处理建议：

| 码 | 客户端动作 |
|---|---|
| `unauthorized` / `forbidden` | 重新认证 / 换有权限的凭据；不要重试原请求 |
| `sql_rejected` / `sql_parse_error` | 修改 SQL，不要原样重试 |
| `invalid_argument` | 修正参数 |
| `confirmation_required` | 带 `{"confirm": true}` 重试 |
| `*_not_found` / `not_found` | 确认资源 id / 名称 |
| `rate_limited` / `quota_exceeded` | 按 `retry_after_secs` / `reset_at` 退避；`retryable=true` |
| `config_error` / `database_error` / `internal_error` | 5xx，最多重试一次并上报 |

`details` 是冻结对象，但只包含调用者已可见的信息；不要依赖未登记字段。

## 4. 兼容性注意

- **唯一破坏点**：失败时 `data` 从 `null` 变成对象。严格断言 `data === null` 的客户端需要改为 `data?.error`。
- 顶层 `code` 仍是 HTTP 状态码（不是业务码）；业务码只在 `data.error` / `structuredContent.error` / 429 `error.data`。
- `message` 文案可能变化；不要把 `message` 用作分支条件。
- 429 旧字段 `retry_after_secs` / `quota_remaining` / `reset_at` 保留，已有退避逻辑无需改。

## 5. 迁移步骤

1. 在错误处理入口增加业务码读取（REST / MCP 两处）；
2. 用业务码替换 message 字符串匹配（至少覆盖 `sql_rejected`、`forbidden`、`*_not_found`、`rate_limited`）；
3. 保留 HTTP 状态兜底，兼容旧服务；
4. 日志同时记录 `code` 与 `message`，便于排障；
5. 灰度一个版本后，再移除 message 匹配。

## 6. 回滚

- 服务端无开关；回滚即退回上一镜像（旧 wire 无 `data.error`）。
- 客户端兼容两版即可，无需随服务端回滚。

## 7. 验收建议

- 400 SQL 拒绝 → `sql_rejected`；
- 403 → `forbidden`；
- 404 工具 → `tool_not_found`；
- 429 → `rate_limited` / `quota_exceeded`，且 `retryable=true`；
- 同一 schema 两次快照 hash 稳定（与错误码无关，但同属 v0.1.0 回归面）。
