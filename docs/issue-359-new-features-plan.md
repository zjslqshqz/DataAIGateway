# Issue #359 新功能计划书（独立 SQL 编辑器 / AI 会话工作台 / 掩码策略集）

> 状态：**草案 v1（已自查核实）** · 日期：2026-12-01 · 来源：Issue #359 第 2/3/5 条
> 已完成的优化项（不在本文范围）：删除 POST 别名（#361）、智能建议弹窗固定尺寸（#362）、numeric/DECIMAL 解码（#360）
> 流程：计划书 → 核实（§6）→ 按 §7 拆分开工；每 PR 一主题，契约先行。

## 0. 范围与非目标

| 块 | 来源 | 性质 |
|---|---|---|
| 独立 SQL 编辑器 | #359-5 | 以编辑器为主的独立页面，复用平台 API |
| AI 会话工作台 | #359-2 | 会话式 AI、可见上下文、可编辑提示词、工具编排 |
| 掩码策略集 | #359-3 | 建议排序 / 应用前可改策略 / 保存为策略集 |

非目标（本批不做）：模型托管与微调、向量库 RAG、跨租户 AI 会话、策略集跨租户共享、移动端布局重构。

## 1. 现有能力与复用接口（核实见 §6）

| 能力 | 现有实现 | 契约 | 证据 |
|---|---|---|---|
| 数据源列表 | `GET /api/v1/datasources` | §33/§48 | `platform-admin/src/router.rs:26` |
| 表名目录（全 schema） | `GET /api/v1/datasources/{id}/tables` | §53 | `router.rs:103` |
| 列元数据（分页） | `GET /api/v1/datasources/{id}/schema` | §52 | `router.rs:99` |
| SQL 只读预检 | `POST /api/v1/mcp/sql/precheck` | §8.1 / §15 | `router.rs:162` |
| 工具列表 / 调用（REST 镜像） | `GET /api/v1/mcp/tools`、`POST /api/v1/mcp/tools/{name}/call` | §15 | `router.rs:142-146` |
| 写工具（四重门） | `<ds>_execute_statement` | §20 | `platform-mcp-server/src/tools.rs` |
| 列脱敏（本地） | `GET/PUT /datasources/{id}/column-masks` | §25 | `router.rs` |
| **掩码策略集 + 绑定** | `GET/POST /mask-policies`、`GET/PUT/DELETE /mask-policies/{id}`、`PUT /datasources/{id}/mask-policy` | **§37（已冻结）** | `router.rs:52,64,68`；`api/maskPolicies.ts` |
| 敏感字段建议 | `POST /datasources/{id}/mask-suggestions`（+`/apply`） | §55 | `api/maskSuggestions.ts` |
| 数据源文档（已发布） | `/datasources/{id}/docs*`、`db://<ds>/docs` | §54 | `api/datasourceDocs.ts` |
| AI 增强（单次） | env 配置 + docs/mask 增强 | §56 | `platform-admin/src/ai.rs` |

前端可复用资产：`components/SqlEditor/index.vue`（TiSQLEditor 封装）、`utils/sqlTabs.ts`（多标签草稿）、`utils/sqlHistory.ts`（执行历史）、`utils/toolTemplates.ts`、`views/mcp-tools/components/ToolInvoker/index.vue`（预检 + 执行 + 结果表格/复制/CSV 导出）。

---

## 2. 独立 SQL 编辑器

### 2.1 目标与交互

- 左侧菜单新增入口 `/sql-editor`（`routes.ts` 的 `meta.title/icon` 即自动进 `SideMenu`）。
- 布局：左侧「数据源 → 库 → 表」树；中间编辑器（复用 `SqlEditor`）；下方结果表格；右侧/底部历史与多标签草稿。
- 交互：切换数据源；双击表 → 调 §52 展示列/索引；执行当前/选中语句；预检失败行内诊断；结果复制/CSV；历史一键载入。

### 2.2 复用接口（不新建）

| 用途 | 方法 / 路径 | 契约 |
|---|---|---|
| 数据源下拉 | `GET /api/v1/datasources` | §33/§48 |
| 树：表名（所有 schema） | `GET /api/v1/datasources/{id}/tables` | §53 |
| 双击表结构 / 补全列 | `GET /api/v1/datasources/{id}/schema?schema=&tables=` | §52 |
| 实时预检 | `POST /api/v1/mcp/sql/precheck` | §8.1/§15 |
| 只读执行 | `POST /api/v1/mcp/tools/{ds}_execute_query/call` | §15/§19.1（截断/游标） |
| 写执行（可选、显式开关） | `POST /api/v1/mcp/tools/{ds}_execute_statement/call` | §20 四重门 + 策略显式启用 |

### 2.3 需新建的契约小节

- **无 wire 新端点**。仅在 `interfaces.md §15` 增补一小节「独立 SQL 编辑器（UI 约定）」：路由 `/sql-editor`、深链 `?ds=&sql=`、权限（`datasource:read` 可见，写工具沿用 §20）、只读/写模式标识。**不新增编号契约小节**。
- 若后续要「跨数据源统一 schema 搜索」的服务端接口，再单独立项。

### 2.4 边界

- 租户/授权沿用 §18.1；跨租户数据源 404。
- 结果截断/游标沿用 §19.1；写工具必须 `readonly=false` + `write_enabled` + 显式策略。
- 树与补全只读元数据，不执行用户 SQL；表数量沿用 §53 上限（2,000 表 / 100 schema）。

### 2.5 分期与验收

- P1a（2026-12-01 已交付）：只读 + 源选择/表树与结构（复用 SchemaBrowser）/预检/执行/结果/历史；e2e `29-sql-editor.spec.ts` 已通过。
- P1b（2026-12-01 已交付）：多标签草稿（新建/切换/关闭/重命名、持久化）与「执行当前语句」，e2e 扩展通过。
- P2（可选，**2026-12-01 已交付**）：写模式开关（仅 `write_enabled && !readonly` 可见）、危险提示与预检隐藏，复用 §20；真实写执行依赖部署四重门。
- 反向用例：移除 `tables` 过滤/预检调用 ⇒ 对应断言变红；写模式未开策略 ⇒ 工具不可见。

---

## 3. AI 会话工作台

### 3.1 目标

- 多轮会话；**上下文可见可编辑**（选择了哪些数据源/表/文档/工具）；**提示词可编辑并复用**；工具调用显式展示与审批。
- 仍遵守：AI 不持有权限，所有工具调用以**调用者身份**走既有授权与租户边界。

### 3.2 复用

- §56 的 OpenAI-compatible 客户端与 env 配置（`PLATFORM_AI_*`，默认关闭）。
- §54 已发布文档（`db://<ds>/docs` 索引 + 表级正文）作为上下文来源。
- §52/§53 的 schema/表目录；§55 掩码建议；§25/§37 掩码；§22 `admin_changes`。
- §15 工具列表/调用镜像（`/api/v1/mcp/tools*`），工具执行复用 `McpRouter`（同授权/审计/QPS/配额）。

### 3.3 需新建的契约小节：**§57 AI 会话工作台（wire，additive）**

> **已冻结（2026-12-01）**：正文见 `interfaces.md §57`（存储/端点/SSE/工具集/安全/限额）。以下为设计摘要，冲突时以 §57 为准。

拟冻结内容：

1. **存储**（迁移 `024_ai_sessions.sql`）：`ai_sessions(id, tenant_id, user_id, title, context_json, created_at, updated_at)`、`ai_messages(session_id, seq, role, content, prompt_template_id, created_at)`、`ai_tool_calls(session_id, message_seq, tool_name, arguments_json, status, result_excerpt, created_at)`。按租户隔离；删除会话级联。
2. **端点**（新增权限点或复用）：
   - `POST /api/v1/ai/sessions`（`tool:call` + 可见数据源）→ `201 {id}`；`GET /api/v1/ai/sessions`、`GET /{id}`、`DELETE /{id}`（`204`）。
   - `POST /api/v1/ai/sessions/{id}/messages`（SSE）：入参 `{content, use_tools, prompt_template_id?}`；事件 `delta` / `tool_call` / `tool_result` / `error` / `done`。
   - `GET/PUT /api/v1/ai/prompt-templates`（租户级，复用 `settings:manage` 或新表；版本化，模板可复用）。
   - 工具执行由服务端完成（不暴露给模型直连数据库），逐条写 `audit_logs`；会话消息**默认不落 prompt/response 正文**（可配置开启）。
3. **上下文快照**：`{datasource_ids[], tables:[{schema,table}], docs_revision?, masks?}`；每次请求前校验调用者仍可见，跨租户 404。
4. **安全**：默认只传元数据（列名/类型/注释/文档），**不传行数据**；显式开关才允许样例行；工具调用前展示参数并可审批（P2）。
5. **兼容性**：新开关 `ai.session_enabled`（缺省 false）；§56 的 `use_ai=true` 单次增强保持逐字节不变；AI 未配置 ⇒ 409 `ai_not_configured`。
6. **反向用例**：会话工具执行绕过授权 ⇒ 403 用例变红；跨租户读会话 ⇒ 404；关闸后 `use_tools` ⇒ 400。

### 3.4 待确认（开工前需定）

1. 会话是否服务端持久化（建议：是，便于复用/审计；替代本地）。
2. 是否允许行数据进入模型（建议：默认否，元数据 + 文档；按需白名单）。
3. 流式协议（建议：SSE，ndjson 事件）。
4. 提示词模板归属（平台级 env 模板 vs 租户级表；建议租户级表 + admin 内置模板）。

### 3.5 分期

- P1：会话壳 + 上下文选择 + 提示词编辑 + **只读**工具调用 + SSE。
- P2：写工具审批（**2026-12-01 已交付**，§57.5.1 双层门）、模板复用（已交付）、上下文过期提示（服务端可见性校验已交付；前端提示可后续）。
- P3（非本批）：RAG / 向量检索、会话分享。
- **状态（2026-12-01）**：契约 §57 已冻结；切片 1–9 已交付（含上游 token 级流式、表级文档正文注入、浏览器 SSE e2e、写工具双层审批 §57.5.1 前后端）。P1/P2 计划内事项全部完成；仅 P3（RAG/会话分享）与「上下文过期前端提示」作为后续可选。

---

## 4. 掩码策略集

### 4.1 现状（关键：策略集已存在）

- §37 已冻结「列脱敏策略集与绑定」：`mask_policies` / `mask_policy_rules` + CRUD + `PUT /datasources/{id}/mask-policy` 绑定；生效集合 = 绑定策略 ∪ 本地 `column_masks`（同名本地优先）。
- §55 建议接口只把勾选项合并写入**本地** `column_masks`；缺「保存为策略集」。
- 差距 = 交互层：排序、应用前改策略、保存为策略集并可选绑定。

### 4.2 复用接口（不新建）

- §37：`GET/POST /mask-policies`、`GET/PUT/DELETE /mask-policies/{id}`、`PUT /datasources/{id}/mask-policy`。
- §55：`POST /datasources/{id}/mask-suggestions`（`use_ai` 可选）、`/mask-suggestions/apply`。
- §25：`GET/PUT /datasources/{id}/column-masks`；前端 `api/maskPolicies.ts` / `api/maskSuggestions.ts` 已有封装。

### 4.3 需新建的契约小节

- **无需新建**。
- 可选加法（不默认做）：§55 增补 `sort=confidence` 服务端排序参数；本批采用**客户端排序**（稳定：置信度 high>medium>low，其次列名），跨端一致性可后续再加。

### 4.4 交互设计

1. 建议列表按置信度降序，显示冲突标记；每行策略下拉可改（写入前仅本地状态）。
2. 「应用所选」：沿用 §55 apply（写本地 `column_masks`）。
3. 「保存为策略集」：弹窗输入名称 → `POST /mask-policies {name, rules}` → 可选立即 `PUT /datasources/{id}/mask-policy` 绑定；重名 409 提示改名。
4. 已绑定策略集在抽屉顶部展示，支持解绑（`policy_id:null`）。

### 4.5 验收与反向

- e2e 扩展 `28-mask-suggestions`：排序断言 → 改策略 → 保存为策略集 → 重开可见 → 绑定/解绑。
- 反向：排序函数改恒等 ⇒ 顺序断言红；保存策略集调错接口（写本地掩码）⇒ 策略集列表断言红。
- **状态（2026-12-01 已交付）**：置信度排序、逐条改策略、保存为策略集（默认绑定、可取消）均已实现；e2e `28-mask-suggestions` **2 条通过**。未做策略集独立管理页（沿用 §37 API）。

---

## 5. 实施拆分（一 PR 一主题）

| 序 | 主题 | 主要改动 | 契约 |
|---|---|---|---|
| 1 | SQL 编辑器 P1（只读） | 前端页面/路由/菜单/树/执行/历史 | §15 增补（UI） |
| 2 | 掩码建议增强 + 策略集保存 | 前端抽屉/排序/改策略/保存/绑定 | 无（复用 §37/§55） |
| 3 | AI 会话契约冻结 | `interfaces.md §57` + 迁移草案 | **§57** |
| 4 | AI 会话后端骨架 | 表/端点/SSE/审计/权限 | §57 |
| 5 | AI 会话前端工作台 | 会话 UI、上下文选择、模板 | §57 |
| 6 | （可选）SQL 编辑器写模式 | 复用 §20 四重门 | 无 |

验证矩阵：前端 `pnpm verify` + 受影响 e2e；后端改动按 `CODEBUDDY.md §3`（fmt/clippy/check/单测 + 真 PG16，必要时容器）；契约 PR 先冻结再有消费者测试。

## 6. 核实记录（2026-12-01 自查）

- 已逐项 `grep`/`ls` 核实：§52/§53/§55/§56/§37 端点与前端封装均存在（证据见 §1 表与 `router.rs` 行号）；`mask_policies` 迁移 `019` 已在库（§37.1）；`ai.rs` 仅 env 配置、无会话概念（符合计划）。
- **命令级证据**：`router.rs` 命中 `datasources/{id}/schema`(99)、`/tables`(103)、`mask-policies`(64,68)、`mask-policy`(52)、`mask-suggestions`(56,60)、`mcp/sql/precheck`(162)；`components/SqlEditor/index.vue`、`utils/{sqlTabs,sqlHistory,toolTemplates}.ts`、`api/{maskPolicies,maskSuggestions,datasourceDocs}.ts` 均存在；`migrations/019_mask_policies.sql` 存在；代码中**无** `ai_sessions`（符合"需新建"）；`SideMenu.vue` 依据 `routes` 的 `meta.title/icon` 自动生成菜单（新增路由即入口）。
- **修正**：原以为「掩码策略集」要新建存储，核实后 §37 已具备 → 本块降级为纯前端交互 + 复用，不新增契约。
- **缺口**：AI 会话需新表与 SSE（新增 §57）；SQL 编辑器无需后端；策略集跨租户/分享不做。
- **风险**：SQL 编辑器写模式受四重门限制（默认隐藏）；AI 会话的权限必须绑定调用者（禁止服务账号提权）；上下文过大需沿用 §56 `MAX_INPUT_CHARS` 截断。

## 7. 开工前待确认

1. 先做第 1 项（SQL 编辑器 P1）是否符合预期优先级？
2. AI 会话四点决策（§3.4）按建议默认值执行，还是需要调整？
3. 掩码「保存为策略集」是否要自动绑定当前数据源（建议：弹窗默认勾选，可取消）？
