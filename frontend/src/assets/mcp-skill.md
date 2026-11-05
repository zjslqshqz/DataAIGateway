---
name: dataaigateway-mcp
description: 通过 DataAIGateway MCP 网关读取数据库元数据并执行只读 SQL（列 schema、表、表结构、示例数据、schema 搜索）。适用于需要真实数据库读数的查询与分析；调用受租户隔离、只读守卫、结果上限、限流配额与审计约束。
---

# DataAIGateway MCP

DataAIGateway 把每个数据源暴露为一组 MCP 工具，**工具名 = `<数据源id>_<工具名>`**（例如数据源 id 为 `orders_db` 时是 `orders_db_list_tables`）。外部联邦目标为 `<目标名>_<远端工具>`。`tools/list` 只返回当前租户可见、且未被策略禁用的工具。

> **裸工具名不可调用**。服务端按 `<数据源id>_` 前缀路由，`list_schemas` / `execute_query` 这类裸名一律返回 `tool not found`；调用前务必以 `tools/list` 返回的名字为准。

## 连接

- **地址**：`__MCP_URL__`（Streamable HTTP，**结尾带 `/`**）。
  - 很多入口反代会把 `/mcp` 301 到 `/mcp/`，而 MCP 客户端对 POST 重定向的跟随行为不一致（Qoder 不跟随），所以直接用带尾斜杠的地址；不要用无斜杠形式。
  - 走 HTTPS 部署时地址必须是 `https://…/mcp/`。
- **认证**：`Authorization: Bearer <token>`。token 为平台 JWT 或 Agent API Key（`pk_` 前缀）；API Key 角色与可见数据源受签发时限制。不要把 token 写入代码、提示词或日志。
- **协议版本**：服务端自动协商 `2024-11-05` / `2025-03-26` / `2025-06-18` / `2025-11-25` / `2026-07-28`。
  - `2026-07-28`（无状态）：每个请求带 `Mcp-Method: <method>`，`params._meta` 必须含 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`。`MCP-Protocol-Version` 头可由网关按 `_meta` 自动补。
  - `2025-06-18` 及更早（有状态）：`initialize` → 响应头 `mcp-session-id` → `notifications/initialized`；同一会话只能沿用建立时的凭据，换 token 会被 403。
- **`Mcp-Name` 头**：凡是请求体带 `params.name` 或 `params.uri` 的方法都必须带，缺失直接 `400 -32020`：
  - `tools/call` → **完整工具名**（含数据源前缀）。缺失返回 `missing required Mcp-Name header for 'tools/call'`。
  - `prompts/get` → 提示词名。
  - `resources/read` → 资源 URI。

## 工具

下表的工具名均省略了 `<数据源id>_` 前缀：

| 工具 | 参数 | 用途 |
|---|---|---|
| `<ds>_list_schemas` | — | 列出数据源的 schema（MySQL 即数据库） |
| `<ds>_list_tables` | `schema?` | 列出表 / 视图 |
| `<ds>_describe_table` | `table`（必填）, `schema?` | 列、可空、默认值、索引、外键、行数估算 |
| `<ds>_execute_query` | `sql`（必填）, `limit?` | 只读查询（SELECT / SHOW / EXPLAIN） |
| `<ds>_sample_data` | `table`（必填）, `schema?`, `limit?` | 采样若干行 |
| `<ds>_search_schema` | `keyword`（必填） | 按名称搜索表 / 列 |
| `<ds>_execute_statement` | `sql`（必填）, `transaction_id?` | 特权写，仅在平台显式开启时出现；默认不可见、不可调用 |

参数说明：

- `schema` 可省略：MySQL 用当前连接默认库，PostgreSQL 用 `search_path`，SQLite 用 `main`。**不要假设 schema 叫 `public`**——那是 PG 习惯，MySQL 里是库名。
- 工具策略要求确认时，首次调用返回 `409`，带 `{"confirm": true}`（与业务参数同层）重试即可。
- 结果默认按行数与字节上限流式截断，返回 `truncated: true`；需要完整结果请聚合或加 `LIMIT`。联邦目标结果超限会直接报错。

## 资源与提示词

- 资源 URI：
  - `db://<数据源id>/schemas`
  - `db://<数据源id>/tables`
  - `db://<数据源id>/table/<schema>/<table>/ddl`
- 提示词（`prompts/get` 的 `arguments`）：
  - `analyze_table`：**必填 `datasource_id`、`table`**；可选 `schema`。
  - `explain_query`：**必填 `datasource_id`、`sql`**。

两个提示词都必须显式传 `datasource_id`，且该数据源必须属于当前租户，否则 404。

## 使用规则

1. 先 `<ds>_list_schemas` / `<ds>_list_tables` / `<ds>_describe_table` 确认结构，不要臆测表名、列名或 schema 名。
2. 只读：写语句、DDL、多语句事务会被拒绝；确需写入时由平台开启 `execute_statement` 并配置策略。
3. 大表先聚合或加 `LIMIT`；结果可能被截断，判断依据是返回里的 `truncated` 字段。
4. 单次调用有超时与 QPS / 日配额限制；`429` 应退避后重试，不要并发轰炸。
5. 错误处理：`400` 参数或协议头缺失；`401` 重新获取 token；`403` 无权限或会话凭据变更；`404` 工具 / 数据源不存在或被策略禁用；`409` 需要 `confirm`；`429` 限流或配额；`5xx` 可重试一次。
6. 所有调用都会写入审计（工具、参数、状态、耗时）；不要把敏感数据放进参数说明或日志。
7. 跨租户的数据源与工具不可见、不可调用（返回 404，不泄露存在性）。

## 示例

假设数据源 id 为 `orders_db`：

1. 列出表：`orders_db_list_tables {}`（或 `{"schema":"shop"}`）
2. 看表结构：`orders_db_describe_table {"table":"orders"}`
3. 只读查询：`orders_db_execute_query {"sql":"SELECT status, COUNT(*) FROM orders GROUP BY status"}`
4. 采样：`orders_db_sample_data {"table":"orders","limit":5}`
5. 提示词：`analyze_table {"datasource_id":"orders_db","table":"orders"}`

## 安装

把本文件（含 YAML frontmatter）整体保存为 `ai_data_skill.md`，粘贴或导入到 Agent 的 Skill 管理页即可；地址已填入当前网关地址，token 由调用方运行时注入。
