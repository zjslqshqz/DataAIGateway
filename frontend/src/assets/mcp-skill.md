---
name: dataaigateway-mcp
description: 通过 DataAIGateway MCP 网关读取数据库元数据并执行只读 SQL（列 schema、表、表结构、示例数据、schema 搜索）。适用于需要真实数据库读数的查询与分析；调用受租户隔离、只读守卫、结果上限与审计约束。
---

# DataAIGateway MCP

DataAIGateway 把每个数据源暴露为一组 MCP 工具，工具名为 `数据源id_工具名`。外部联邦目标为 `目标名_工具名`。`tools/list` 只返回当前租户可见的工具。

## 连接

- 地址：`__MCP_URL__`（Streamable HTTP）
- 认证：`Authorization: Bearer <token>`；token 为平台 JWT 或 Agent API Key（`pk_` 前缀）。不要写入代码或日志。
- 协议版本：服务端自动协商 `2024-11-05` / `2025-03-26` / `2025-06-18` / `2025-11-25` / `2026-07-28`。
  - `2026-07-28`（无状态）：握手 `server/discover`；每个请求带 `Mcp-Method: <method>`，且 `params._meta` 含 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`。
  - `2025-06-18` 及更早（有状态）：`initialize` → 响应头 `mcp-session-id` → `notifications/initialized`；同一会话只能使用建立时的凭据。
- `resources/read` 与 `prompts/get` 需额外带 `Mcp-Name` 头（资源 URI 或提示词名）。

## 工具

按「先看结构、再查数据」的顺序调用：

| 工具 | 参数 | 用途 |
|---|---|---|
| `list_schemas` | — | 列出数据源的 schema |
| `list_tables` | `schema?` | 列出表 / 视图 |
| `describe_table` | `schema?`, `table` | 列、可空、默认值、索引、外键、行数估算 |
| `execute_query` | `sql` | 只读查询（SELECT / SHOW / EXPLAIN） |
| `sample_data` | `schema?`, `table`, `limit?` | 采样若干行 |
| `search_schema` | `keyword` | 按名称搜索表 / 列 |

`execute_statement`（特权写）仅在平台显式开启时出现，默认不可见、不可调用。

## 资源与提示词

- 资源：`db://<ds>/schemas`、`db://<ds>/tables`、`db://<ds>/table/{schema}/{table}/ddl`
- 提示词：`analyze_table`、`explain_query`

## 使用规则

1. 先 `list_schemas` / `list_tables` / `describe_table` 确认结构，不要臆测表名或列名。
2. 只读：写语句、DDL、多语句事务会被拒绝；需要写入请走平台的特权写流程。
3. 结果有行数与字节上限；大表先聚合或加 `LIMIT`，超限会直接报错而不是截断。
4. 单次调用有超时与 QPS / 配额限制；遇到 `429` 应退避后重试，不要并发轰炸。
5. 错误处理：`401` 重新获取 token；`403` 无权限；`404` 工具或数据源不存在；`5xx` 可重试一次。
6. 所有调用都会写入审计（工具、参数、状态、耗时）；不要把敏感数据放进参数说明或日志。

## 示例

1. `list_tables {"schema":"public"}`
2. `describe_table {"schema":"public","table":"orders"}`
3. `execute_query {"sql":"SELECT status, count(*) FROM orders GROUP BY status"}`

## 安装

把本文件（含 YAML frontmatter）整体粘贴到 Agent 的 Skill 管理页即可安装；地址已按上方 MCP 地址填入，token 由调用方运行时注入。
