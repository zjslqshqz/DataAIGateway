---
name: dataaigateway-mcp
description: 通过 DataAIGateway MCP 网关读取数据库元数据并执行只读 SQL（列 schema、表、表结构、示例数据、schema 搜索）。适用于需要真实数据库读数的查询与分析；调用受租户隔离、只读守卫、结果上限、限流配额与审计约束。
version: 1.1.3
backend: "DataAIGateway >= 0.0.6"
---

# DataAIGateway MCP

> **Skill 版本 1.1.3**（2026-12-01）
> **对应后端**：DataAIGateway **v0.0.6 及以上**。其中 `gateway_status`、`search_schema_page`、`execute_query` 的 `cursor` / `max_bytes` / 截断元数据要求后端包含 **2026-11-06 批次**（v0.0.7 起）；「显式传入不存在的 schema 也报 `missing_schema`」要求 **v0.0.8 及以上**；「`gateway_status` 按凭据作用域裁剪并返回 `scope`」要求 **v0.0.9 及以上**；已发布数据源文档资源（`db://<ds>/docs` 与表文档）要求 **v0.0.13 及以上**；**`numeric` / `DECIMAL` 返回十进制字符串**要求后端包含 **2026-12-01 修复**（v0.0.13 之后的构建）；旧构建该类型会返回 `null`。
> 旧构建没有 `gateway_status` 时：按原有 6 个工具使用，不要传 `cursor` / `max_bytes`；`truncated: true` 仅表示被截断，没有 `next_cursor`。

DataAIGateway 把每个数据源暴露为一组 MCP 工具，**工具名 = `<数据源id>_<工具名>`**（例如数据源 id 为 `orders_db` 时是 `orders_db_list_tables`）。外部联邦目标为 `<目标名>_<远端工具>`。`tools/list` 只返回当前租户可见、且未被策略禁用的工具。

> **裸工具名不可调用**。服务端按 `<数据源id>_` 前缀路由，`list_schemas` / `execute_query` 这类裸名一律返回 `tool not found`；调用前务必以 `tools/list` 返回的名字为准。
>
> **例外**：全局工具 `gateway_status` 不带 `<数据源id>_` 前缀，用于诊断「为什么看不到工具」；零数据源时也会出现在 `tools/list`。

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

下表的 per-data-source 工具名均省略了 `<数据源id>_` 前缀；`gateway_status` 是全局工具。

| 工具 | 参数 | 用途 |
|---|---|---|
| `<ds>_list_schemas` | — | 列出数据源的 schema（MySQL 即数据库） |
| `<ds>_list_tables` | `schema?` | 列出表 / 视图；省略 schema 时用默认 schema |
| `<ds>_describe_table` | `table`（必填）, `schema?` | 列、可空、默认值、索引、外键、行数估算 |
| `<ds>_execute_query` | `sql`（必填）, `limit?`, `max_bytes?`, `cursor?` | 只读查询（SELECT / SHOW / EXPLAIN），支持预算与续取 |
| `<ds>_sample_data` | `table`（必填）, `schema?`, `limit?` | 采样若干行 |
| `<ds>_search_schema` | `keyword`（必填） | 按名称搜索表 / 列（表名命中每表 1 条，列名命中逐列） |
| `<ds>_search_schema_page` | `keyword`（必填）, `cursor?`, `limit?` | 分页搜索；返回 `{ matches, truncated, next_cursor }` |
| `<ds>_inspect_metadata` | `schema?`, `tables?`, `cursor?`, `limit?` | 按表聚合列 / 主键 / 索引 / 外键；keyset 游标 |
| `<ds>_sample_tables` | `tables`（必填）, `schema?`, `limit?`, `max_bytes?` | 批量采样；逐表 `error`，总字节预算 |
| `<ds>_table_stats` | `table`（必填）, `schema?`, `checksum?` | 表大小 / 行估计 / engine / auto_increment；MySQL 可选 CHECKSUM |
| `<ds>_schema_snapshot` | `schema?`, `tables?` | 归一化 schema 快照 + `sha256`；无状态，客户端自行比对 |
| `<ds>_execute_statement` | `sql`（必填）, `transaction_id?` | 特权写，仅在平台显式开启时出现；默认不可见、不可调用 |
| `gateway_status` | — | 全局诊断：`scope`（key/tenant）、数据源/工具计数、`features`、`reason`；计数只覆盖调用者作用域，零数据源也可见；`datasources[].server_version` 提供各可见源的数据库版本（best-effort，可能为 `null`） |

参数说明：

- `schema` 可省略：优先取数据源 `allowed_schemas` 的第一个；未配置时 MySQL 用当前连接默认库，PostgreSQL 用 `search_path`，SQLite 用 `main`。**不要假设 schema 叫 `public`**——那是 PG 习惯，MySQL 里是库名。
- schema（省略时的默认值，或显式传入值）不存在时，`list_tables` / `describe_table` / `sample_data` 返回错误，消息以 `missing_schema` 开头；schema 存在但为空则正常返回空结果。显式值仍须在 `allowed_schemas` 白名单内，否则先返回 `Forbidden`。
- `information_schema` 只读查询：`allowed_schemas` 为空时可直接用 `execute_query` 查询（其它系统 schema 仍拒绝）；配了白名单的数据源需把 `information_schema` 显式加入，并把业务库放在第一位以免占用默认 schema。
- `execute_query` 的结果被截断时：
  - `truncated: true`；
  - `next_cursor`（字符串或 `null`）；有游标时带原 `sql` 和该 cursor 再调一次即可续取；
  - `truncation_reason`：`row_limit` / `byte_budget`；
  - 无游标时 `no_cursor_reason`：`statement_not_paginable`（SHOW/EXPLAIN）、`byte_budget_zero_rows`、`cursor_disabled`；
  - `effective_max_bytes` / `response_bytes` / `largest_row_bytes` 用于控制输出大小。
- `max_bytes` 必须在 `[1024, 策略上限]` 内；超过策略上限报 `max_bytes_exceeds_limit`，不会静默截断到上限。工具参数 schema 也声明了 `minimum: 1024`，客户端会先拦，服务端仍会兜底。
- **结果值类型**：整数 / 浮点为 JSON number，布尔为 boolean，文本 / UUID / 时间戳为 string，SQL NULL 为 `null`；**精确十进制（PG `numeric`、MySQL `DECIMAL`）为十进制字符串**（去掉多余尾零，如 `"399.5"`），避免浮点精度损失——需要数值运算时请自行解析，不要假定它是 number。
- `search_schema` 返回数组；`search_schema_page` 返回对象并支持 `cursor`。
- 工具策略要求确认时，首次调用返回 `409`，带 `{"confirm": true}`（与业务参数同层）重试即可。

## 资源与提示词

- 资源 URI：
  - `db://<数据源id>/schemas`
  - `db://<数据源id>/tables`
  - `db://<数据源id>/table/<schema>/<table>/ddl`
  - `db://<数据源id>/docs`：**已发布**数据文档索引（JSON，含概览与表摘要；未发布 / 草稿永不出现，无文档返回 404）
  - `db://<数据源id>/table/<schema>/<table>/doc`：已发布的单表文档（`text/markdown`）
- 提示词（`prompts/get` 的 `arguments`）：
  - `analyze_table`：**必填 `datasource_id`、`table`**；可选 `schema`。
  - `explain_query`：**必填 `datasource_id`、`sql`**。

两个提示词都必须显式传 `datasource_id`，且该数据源必须属于当前租户，否则 404。

## 使用规则

1. 先 `<ds>_list_schemas` / `<ds>_list_tables` / `<ds>_describe_table` 确认结构，不要臆测表名、列名或 schema 名。
2. 只读：写语句、DDL、多语句事务会被拒绝；确需写入时由平台开启 `execute_statement` 并配置策略。
3. 大表先聚合或加 `LIMIT`；结果可能被截断，判断依据是 `truncated`；有 `next_cursor` 时续取到 `null` 为止。
4. 单次调用有超时与 QPS / 日配额限制；`429` 按 `Retry-After`（REST）或错误 `data.retry_after_secs` / `quota_remaining` / `reset_at`（MCP）退避，不要并发轰炸。
5. 错误处理：**优先读业务码**——REST 用 `data.error.code`；非 429 MCP 用 `structuredContent.error.code`；429 MCP 用 `error.data.code`。`message` 只用于展示。常用码：`sql_rejected` / `sql_parse_error`（改 SQL）、`invalid_argument`（改参数）、`unauthorized` / `forbidden`（重新认证或换权限）、`*_not_found` / `not_found`（确认资源）、`confirmation_required`（带 `confirm: true` 重试）、`rate_limited` / `quota_exceeded`（按 `retry_after_secs` / `reset_at` 退避）、`config_error` / `database_error` / `internal_error`（5xx，最多重试一次）。旧服务无业务码时按 HTTP 状态兜底。
6. 所有调用都会写入审计（工具、参数、状态、耗时）；不要把敏感数据放进参数说明或日志。
7. 跨租户的数据源与工具不可见、不可调用（返回 404，不泄露存在性）。
8. 看不到任何 `<ds>_` 工具时，先调 `gateway_status`：`scope` 说明统计范围（`key` = 当前 Key 绑定的数据源，`tenant` = 本租户全部），`features` 用于探测能力，`reason` 给出 `no_datasource` / `datasource_not_found` / `all_tools_disabled` / `all_tools_denied`。

## 示例

假设数据源 id 为 `orders_db`：

1. 列出表：`orders_db_list_tables {}`（或 `{"schema":"shop"}`）
2. 看表结构：`orders_db_describe_table {"table":"orders"}`
3. 只读查询：`orders_db_execute_query {"sql":"SELECT status, COUNT(*) FROM orders GROUP BY status"}`
4. 采样：`orders_db_sample_data {"table":"orders","limit":5}`
5. 分页搜索：`orders_db_search_schema_page {"keyword":"order","limit":50}`
6. 诊断：`gateway_status {}`
7. 提示词：`analyze_table {"datasource_id":"orders_db","table":"orders"}`

## 安装

把本文件（含 YAML frontmatter）**整体另存为 `SKILL.md`**（文件名必须为 `SKILL.md`），粘贴或导入到 Agent 的 Skill 管理页即可；地址已填入当前网关地址，token 由调用方运行时注入。页面上的「下载」按钮会直接生成 `SKILL.md`。
