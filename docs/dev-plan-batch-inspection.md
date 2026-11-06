# 批量巡检能力 — 第 1 批开发计划

> 版本：2026-11-06 · 依据：客户需求建议（0.0.6）+ 五轮评审回复
> 状态：**已完成**，PR1–PR5 全部合并并随 `v0.0.7` 发布；后续计划见 `docs/dev-plan-remaining-2026-11.md`
> 关联契约：`docs/interfaces.md` §8.2 / §8.3 / §8.4 / §8.5 / §10.3 / §18.1 / §19.1.1

## 1. 背景与范围

客户在 0.0.6 上做 7 表巡检时暴露的主要问题：逐表调用、无批量结构、截断不可见、空工具集不可诊断、默认 schema 不生效、无批量元数据。前两项（截断续取、默认 schema）已在 #233 / #234 合入主干。

第 1 批只做**能直接降低排障成本、且不改变现有 6 个工具形状**的六项：

1. 全局 `gateway_status`；
2. `execute_query` 的 `max_bytes` / `response_bytes` / `effective_max_bytes` / `truncation_reason` / `no_cursor_reason` / `largest_row_bytes`；
3. `missing_schema`；
4. `search_schema_page` + 旧 `search_schema` 去重；
5. 429 两面语义统一；
6. 发布包含 #233 / #234 的 tag。

**非目标**：`inspect_schema` / `inspect_metadata`（第 2 批）、`table_stats` / 无状态快照 / 结构化错误码（第 3 批）、健康检查模板注册（独立立项）、多语句执行、开放 `information_schema`、持久化快照。

## 2. 冻结的关键决策

| 决策 | 内容 |
|---|---|
| `gateway_status` 命名 | 全局工具，无 `<ds>_` 前缀；零数据源时仍出现在 `tools/list`；不改用资源作为唯一入口 |
| `features` | 冻结四个值：`max_bytes` / `next_cursor` / `default_schema` / `gateway_status`；后续只增不改名 |
| `max_bytes` 超限 | **报错** `max_bytes_exceeds_limit`，带 `requested` / `limit` / `effective_max_bytes`；不静默 clamp |
| 游标 | TTL 600s 绝对过期；`OFFSET` 重放；允许重复/漏行，不保证快照；非幂等；不适合一致性报告 |
| 截断原因 | `truncation_reason`（`row_limit` / `byte_budget`）与 `no_cursor_reason`（`statement_not_paginable` / `byte_budget_zero_rows` / `cursor_disabled`）分开 |
| `search_schema` | 旧工具保持数组形状；新增 `search_schema_page` 返回对象；表名命中按表去重，列名命中逐列 |
| `missing_schema` | schema 不存在 → 错误；schema 存在但 0 表 → `[]` |

## 3. PR 拆分与文件范围

### PR 1 — 契约冻结（docs-only）

- 文件：`docs/dev-plan-batch-inspection.md`、`docs/interfaces.md`
- 内容：§8.2（第 7 个工具 + 全局工具例外）、§8.3（`missing_schema`、`search_schema` 去重）、§8.4（`search_schema_page`）、§8.5（`gateway_status`）、§10.3（429 两面）、§18.1（tools/list 例外）、§19.1.1（`max_bytes` / 截断元数据 / 游标一致性）
- 验收：docs-ci 通过；引用小节存在；不新增未定义字段

### PR 2 — `gateway_status` 全局工具

- 文件：`platform-mcp-server/src/tools.rs`、`platform-gateway/src/router.rs`、`platform-gateway/src/datasource_backend.rs`、`platform-gateway/src/rmcp_server.rs`、`platform-server/src/main.rs`、相关测试
- 内容：
  - `DatabaseTools` 提供 `status(ctx)` 与全局 `ToolSpec`；
  - `list` 在零数据源时也返回 `gateway_status`；
  - `call` 在 `split_tool_name` 之前识别；
  - `McpRouter` 放行全局工具的授权/列表路径；
  - 返回 `tenant_id` / `build_version` / `features` / 计数 / `reason`。
- 反向用例：去掉全局分支后零数据源 `tools/list` 为空；恢复后可见。
- 验收：零数据源、全部工具禁用、Key 绑定失效三种场景的 `reason` 正确；不泄露其它租户。

### PR 3 — `execute_query` 预算与截断元数据

- 文件：`platform-datasource/src/adapter.rs`、`platform-mcp-server/src/tools.rs`、测试
- 内容：
  - `QueryLimits` 增加 `max_bytes` 请求值（或独立参数）；超过策略 → `max_bytes_exceeds_limit`；
  - `QueryResult` 增加截断原因（`row_limit` / `byte_budget`）与 `largest_row_bytes`；
  - 结果增加 `response_bytes` / `effective_max_bytes` / `truncation_reason` / `no_cursor_reason`；
  - `response_bytes` 不含自身字段。
- 反向用例：去掉原因字段后，`SHOW` 与字节裁空无法区分；去掉 `max_bytes` 校验后超限请求被静默接受。
- 验收：三方言单测；SQLite 集成分页；`max_bytes` 边界（= / > / <）覆盖。

### PR 4 — `missing_schema` + `search_schema_page`

- 文件：`platform-datasource/src/adapter.rs`、`platform-mcp-server/src/tools.rs`、测试
- 内容：
  - 三方言 `schema_exists`（catalog 查询）；
  - `list_tables` 默认 schema 不存在 → `missing_schema`；
  - 新增第 7 个 per-ds 工具 `search_schema_page`；
  - 旧 `search_schema` 去重修复。
- 反向用例：去掉 catalog 检查后缺失 schema 返回 `[]`；去掉去重后表名命中按列数重复。
- 验收：`search_schema` 条数变少但字段不变；新工具分页可续取；工具计数测试更新。

### PR 5 — 429 两面语义

- 文件：`platform-gateway/src/error.rs`、`middleware/rate_limit.rs`、`middleware/governance.rs`、`platform-admin/src/response.rs`、`platform-mcp-server`（错误映射）
- 内容：
  - REST 429 + `Retry-After`；
  - MCP JSON-RPC error `data` 带 `retry_after_secs` / `quota_remaining` / `reset_at`；
  - 两侧数值一致。
- 反向用例：去掉 `Retry-After` 后头缺失；去掉 MCP data 后退避字段缺失。
- 验收：REST 与 MCP 两条路径各一条集成用例。

### 发布

- 5 个 PR 合并后按 `docs/release-runbook.md` 打 tag；发布说明标注 `search_schema` 去重导致条数变化。
- 若两周内无法发布，回补 #233 / #234 与第 1 批补丁。

## 4. 依赖与顺序

```
PR1 契约 → PR2 gateway_status → PR3 execute_query 元数据 → PR4 missing_schema/search_schema_page → PR5 429 → tag
```

- PR2 是 keystone：零数据源可见性、全局路由、策略豁免必须先通。
- PR3 与 PR4 都改 `adapter.rs`，必须串行；PR4 依赖 PR3 的截断原因字段。
- PR5 改错误模型，放最后，避免前面反复改。

## 5. 验证矩阵（每个 PR）

| 类型 | 最低验证 |
|---|---|
| docs | `git diff --check` + docs-ci；引用小节存在 |
| Rust lib/handler | `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings` + `cargo check --workspace --all-targets` + 相关单测 |
| 真实依赖 | `db-tests`（真 PG16）；涉及三方言的改动补 SQLite 集成用例 |
| 前端 | 第 1 批无前端改动；若工具计数断言受影响，跑 `pnpm --dir frontend verify` |

## 6. 风险

1. `gateway_status` 破坏 `<ds>_<tool>` 不变量：router / rmcp / 策略三处都要显式例外，遗漏会导致零数据源仍为空。
2. `search_schema_page` 增加第 7 个工具：`BASE_TOOLS`、schema、工具计数测试、前端工具页都要同步。
3. `truncation_reason` 需要 `QueryResult` 扩展：三方言都要改，不能只改 PG。
4. `response_bytes` 自引用：必须先构造其余字段、再计数、最后插入自身。
5. `missing_schema` 不能用「表数为 0」判断：必须查 catalog，且 SQLite 要区分 attached DB 是否存在。

## 7. 状态

> 2026-11-06：PR1–PR5 全部合并（#235–#240）；CI `db-tests` 优化单独合并（#239）。已随 `v0.0.7`（`4a572c0`）发布。

- [x] PR1 契约冻结
- [x] PR2 `gateway_status`
- [x] PR3 `execute_query` 元数据
- [x] PR4 `missing_schema` + `search_schema_page`
- [x] PR5 429 两面语义
- [x] 发布 tag（`v0.0.7`，包含 #233 / #234 与第 1 批全部内容）
