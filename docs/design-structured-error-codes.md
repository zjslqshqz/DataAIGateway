# 结构化错误码设计（B3-03 提案）

> 状态：**设计提案，未冻结契约、未改代码**。B3-03 属破坏性变更，需先评审后再进入契约与实现。
> 关联：`docs/interfaces.md §1`（HTTP envelope）、`§6.1`（MCP 版本）、`docs/progress.md §7`、`docs/dev-plan-remaining-2026-11.md §7`。

## 1. 现状

- 管理 API 统一 envelope 为 `{ code, data, message }`；`code` 当前**就是 HTTP 状态码**（`PlatformError::api_code() -> http_status()`），所以所有 400 共用一个 `code=400`，所有 404 共用一个 `code=404`。
- `message` 是唯一可区分具体错误的字段，客户端只能做字符串匹配；文案一改就断。
- 429 已在 `data` 里带 `retry_after_secs` / `quota_remaining` / `reset_at`（§10.3），是唯一部分结构化的错误。
- MCP 面把错误映射为 JSON-RPC `error`；业务错误与协议错误混在同一个 `code` 空间里，客户端无法稳定区分 `tool_not_found` 与 `internal_error`。
- `PlatformError` 已有 14+ 变体（not found / forbidden / sql rejected / parse / confirmation / conflict / transaction / quota / config / database / internal），信息足够，缺的是**稳定的 wire 标识**。

## 2. 目标与非目标

**目标**

- 给每个可预期错误一个**稳定、可枚举、不随文案变化**的字符串码。
- HTTP 状态码、现有 envelope 形状、现有 `message` 保持兼容；新字段只增不改。
- 429 / 确认 / 事务 / 配额等错误带结构化 `details`，客户端不必解析 message。
- HTTP 与 MCP 两面共享同一套业务码。

**非目标**

- 本提案**不**改 HTTP 状态码，**不**改 MCP JSON-RPC 协议码，**不**删除 `code` / `message`。
- 不做 i18n 错误文案；`message` 仍是人类可读、但不保证稳定。
- 不把堆栈、SQL 原文、凭证、租户内部 id 放进 `details`。

## 3. 提议的 wire 形状

### 3.1 HTTP（additive）

```json
{
  "code": 400,
  "data": {
    "error": {
      "code": "sql_rejected",
      "message": "SQL rejected by read-only guard: INSERT is not allowed",
      "retryable": false,
      "details": { "reason": "write_statement" }
    }
  },
  "message": "SQL rejected by read-only guard: INSERT is not allowed"
}
```

- `code` 继续是 HTTP 状态码，旧客户端零改动。
- 新增 `data.error`；`data` 在非 429 错误上原本是 null，现在是对象，旧客户端若把 `data` 当 null 需容忍（这是本提案唯一的兼容风险，需评审确认）。
- 429 时 `data` 同时保留 `retry_after_secs` / `quota_remaining` / `reset_at`，并新增 `error`。

### 3.2 MCP（additive）

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "error": {
    "code": -32602,
    "message": "SQL rejected by read-only guard: INSERT is not allowed",
    "data": {
      "code": "sql_rejected",
      "retryable": false,
      "details": { "reason": "write_statement" }
    }
  }
}
```

- `error.code` 保持 JSON-RPC 协议码（-32602 invalid params / -32603 internal / 其它）；429 业务码放 `error.data.code`，非 429 保持 tool-result 语义，业务码放 `structuredContent.error`（2026-11-09 定稿，避免把工具执行错误升级为协议异常）。
- 不改 `error.message` 的现有文案；客户端可继续读，但应改用 `data.code`。

## 4. 业务码词表（提案）

命名规则：小写 snake_case，按域前缀；**一旦发布永不复用**。下表是首版候选：

| 业务码 | 来源 | HTTP | retryable | details（建议） |
|---|---|---:|---|---|
| `unauthorized` | `PlatformError::Unauthorized` / `GatewayError::Unauthorized` | 401 | false | — |
| `forbidden` | `Forbidden` | 403 | false | — |
| `datasource_not_found` | `DataSourceNotFound` | 404 | false | `datasource_id`（仅调用者可见 id） |
| `credential_not_found` | `CredentialNotFound` | 404 | false | `datasource_id` |
| `tool_not_found` | `ToolNotFound` | 404 | false | `tool` |
| `transaction_not_found` | `TransactionNotFound` | 404 | false | —（不泄露存在性） |
| `not_found` | 自定义 `ApiError` 404（tags / api-keys / tenants / support-sessions 等） | 404 | false | `resource`（可选） |
| `sql_rejected` | `SqlRejected` | 400 | false | `reason`（类别，不含完整 SQL） |
| `sql_parse_error` | `SqlParseError` | 400 | false | `position`（可选） |
| `invalid_argument` | `BadRequest` | 400 | false | `field`（可选） |
| `confirmation_required` | `ConfirmationRequired` | 409 | false | `tool` |
| `conflict` | `Conflict` | 409 | false | `resource`（可选） |
| `transaction_rejected` | `TransactionRejected` | 400 | false | `reason` |
| `transaction_limit_reached` | `TransactionLimitReached` | 409 | true | `datasource_id` / `limit` |
| `quota_exceeded` | `QuotaExceeded` / `GatewayError::QuotaExceeded` | 429 | true | `quota_remaining` / `reset_at` |
| `rate_limited` | `GatewayError::RateLimited` | 429 | true | `retry_after_secs` |
| `config_error` | `Config` | 500 | false | —（只记日志，不回显配置值） |
| `database_error` | `DatabaseError` | 500 | false | `db_type`（可选，不含驱动原文） |
| `internal_error` | `Internal` / 未分类 | 500 | false | — |

- 旧 `code=400/404/409` 保留；客户端迁移期可同时读 `data.error.code` 与旧 `code`。
- `details` 只放**调用者已可见**的标识；不放所有者、租户内部 id、SQL 全文、凭证。

## 5. 兼容性与版本策略

- **Phase 1（additive，建议先做）**：加 `data.error`，旧字段/状态码不动；发布说明标注「新字段，可选用」。
- **Phase 2（客户端采用）**：Skill / SDK / 前端改用 `data.error.code`；保留 message 兜底。
- **Phase 3（可选 major）**：若要把顶层 `code` 改成字符串，必须大版本 + 全量契约评审；本提案**不建议**在 v0.1.x 做。
- 业务码是**长期 API**：只增不复用；删除/改名视为 major。
- `message` 不承诺稳定；日志与告警可继续用，但程序判断一律用业务码。

## 6. 实施切片（评审通过后）

| 切片 | 内容 | 文件 | 验证 |
|---|---|---|---|
| S1 | `ErrorCode` 枚举 + `PlatformError::error_code()` / `details()` 纯函数 | `platform-core/src/error.rs` | 穷举映射单测；不改 wire |
| S2 | admin envelope 增加 `data.error`；429 字段合并 | `platform-admin/src/response.rs` | HTTP golden 用例；旧字段断言不变 |
| S3 | MCP `error.data.code/details` | `platform-gateway/src/rmcp_server.rs` | JSON-RPC golden 用例；协议码不变 |
| S4 | 前端 / Skill / SDK 改用业务码 | `frontend/**`、`mcp-skill.md` | type-check + e2e；旧 message 兜底 |
| S5 | 文档与弃用说明 | `interfaces.md`、`progress.md`、release notes | 引用路径 / 消费者测试 |

每个切片独立 PR；S1 不改 wire，可先行；S2/S3 前需冻结契约小节（预计 §45）。

## 7. 验收与反向用例

- 穷举 `PlatformError` / `GatewayError` 变体 → 业务码唯一、非空、snake_case；未知变体回落 `internal_error`（fail-safe，不 panic）。
- HTTP golden：400/401/403/404/409/429/500 各一条，断言 `data.error.code` 与旧 `code` 同时存在；旧字段逐字不变。
- MCP golden：协议码保持 -32602/-32603；`error.data.code` 与 REST 同一业务码。
- **反向**：去掉 `data.error` → 新客户端用例变红；把 `message` 改成随机文案 → 旧断言仍绿、业务码不变。
- 429：`retry_after_secs` / `quota_remaining` / `reset_at` 两面具值一致（§10.3）。

## 8. 风险与待评审问题

1. **`data` 从 null 变对象**：是否有客户端严格断言 `data === null`？建议先发 additive beta，观察一个版本。
2. 业务码是否需要域前缀（`sql.rejected` vs `sql_rejected`）？本提案选扁平 snake_case，便于日志检索。
3. `details` 的字段是否进入契约（强 schema）还是「best-effort」？建议首版只冻结 `code` / `retryable`，details 标记为可选。
4. MCP 是否要把业务码提升为 JSON-RPC `error.code`？不建议：会与协议码冲突，且破坏标准客户端。
5. 是否在 v0.1.0 一起发？建议 S1 随 v0.1.0，S2/S3 单独小版本，避免大版本前堆变更。

## 9. 需要确认的决策

- [ ] 接受 Phase 1 additive（`data.error`）作为下一步？
- [ ] 业务码词表是否按 §4 冻结，或先只做 5 个高频码（sql_rejected / tool_not_found / forbidden / quota_exceeded / internal_error）？
- [ ] `details` 是否只冻结 `code` + `retryable`，其余 best-effort？
- [ ] 是否确认不在 v0.1.x 改顶层 `code` 类型？
