# 数据源 AI 辅助计划书：文档生成与敏感字段建议

> 日期 2026-12-01 · 状态：**P1–P4 已落地**（确定性文档、MCP 文档资源、前端文档抽屉、规则型掩码建议、可选 AI 增强）
> 关联：`docs/interfaces.md §12/§12.1`（MCP resources/prompts）、`§25`（列级脱敏）、`§37`（脱敏策略集）、`§52/§53`（schema 元数据）；`docs/sql-editor-plan.md`
> 结论：**不做编辑器内 AI widget**。AI 辅助放在数据源侧：生成可发布、可复用的数据源文档，并通过 MCP 暴露；同时基于表结构给出敏感字段掩码建议。两者都以「只读元数据、人工确认、默认不自动改配置」为前提。

---

## 0. 摘要

本计划把 AI 能力用在平台真正有差异化的位置，而不是 SQL 输入框旁边：

1. **数据源文档**：接入数据源后，由平台采集 schema / 表 / 列 / 注释 / 主键 / 索引 / 外键，生成结构化文档；AI 可选地补充表用途、字段语义和注意事项。文档经人工审核后发布，通过 MCP resource 提供给外部模型，避免每次对话都重新分析。
2. **敏感字段建议**：基于列名、类型、注释和可选的 AI 判断，输出带置信度与理由的掩码建议；管理员确认后写入现有 `column_masks` / `mask_policies`。**默认不自动应用**，避免误判破坏查询或产生错误的安全感。

核心原则：

- **元数据，不读行数据**：生成文档和掩码建议都只调用 `list_schemas` / `list_tables` / `inspect_metadata` / `describe_table`，不执行 `SELECT`、不采样、不落行内容。
- **确定性基线优先**：没有模型也能生成文档骨架和规则型掩码建议；AI 是增强项，失败时降级而不是阻塞主流程。
- **人工审核后发布**：AI 生成内容不直接进入 MCP 视图；草稿、发布、归档分离。
- **掩码建议默认只建议**：第一版不自动改配置；后续如需自动应用，只允许租户显式开启且限于高置信度精确规则。
- **复用现有授权与生效链路**：文档与建议复用数据源租户隔离、数据源级授权、`column_masks` / `mask_policies` 与 `McpRouter::dispatch` 掩码出口，不新增第二套执行路径。

---

## 1. 现状盘点（已核实）

### 1.1 已具备

| 能力 | 现状 | 与本计划的关系 |
|---|---|---|
| MCP resources | `db://<ds>/schemas`、`db://<ds>/tables`、`db://<ds>/table/<schema>/<table>/ddl`；内容由 `platform-mcp-server::McpCatalog` 从实时元数据构造 | 新增「已发布文档」资源；现有资源不动 |
| MCP prompts | `analyze_table`、`explain_query`；每次由模型临时分析，结果不持久化 | 文档资源提供稳定、可审核、可复用的版本化上下文 |
| 元数据 | `describe_table` 已返回列、类型、可空、默认值、主键、列注释、索引、外键、估算行数（PG/MySQL；SQLite 注释与外键能力有限） | 文档与掩码建议的主要输入 |
| schema 元数据 API | §52 `GET /datasources/{id}/schema`（只返回 name/data_type，300s 缓存）；§53 `GET /datasources/{id}/tables`（全 schema 表名） | 不扩展现有 DTO；新流程在服务端直接复用适配器元数据，避免把注释/索引/外键暴露成通用补全接口 |
| 列掩码 | §25：`column_masks` 按 **列名**（不是表.列）匹配，策略 `full` / `partial` / `null`；§37：策略集 + 数据源绑定，本地覆盖优先 | 掩码建议复用同一语义；应用后由现有 dispatch 出口生效 |
| 管理面 | `ColumnMaskDrawer.vue` 已支持手工增删、策略选择、试算、策略绑定 | 新增「智能建议」入口，不重做现有抽屉 |
| 授权 | `datasource:read` / `datasource:write`；跨租户 404；数据源级 grant 拒绝 403；`settings:manage` 管系统配置 | 文档读取、生成、发布、应用建议按同一矩阵授权 |
| 审计 | `AdminChangeRepo` 记录管理写操作 | 生成、发布、应用建议写审计；不记录文档全文或模型输入 |
| 存储基线 | 迁移已到 `022_totp.sql` | 新迁移从 `023` 起 |
| AI 集成 | **当前无任何 LLM 客户端、模型配置或调用代码** | 本计划新增；第一版建议全局 env 配置、默认关闭 |

### 1.2 关键约束

- **掩码粒度是列名，不是表.列**：结果集经过别名 / JOIN / 子查询后拿不到可靠表归属（§25.1 明确选择粗粒度）。因此同名列会一起被掩码；掩码建议必须按列名聚合，并在 UI 明确提示影响范围。
- **MCP Catalog 目前是同步列表 + 异步读取**：`list_resources` 只根据 registry 可见性返回固定资源；新增「已发布文档」不能假设存在性可同步查询（详见 §4.3）。
- **没有任务队列**：现有后台任务是最小化 `tokio::spawn` + 定时器；文档生成需要单独的并发与恢复策略。
- **注释也是不可信输入**：列注释可能包含业务敏感信息或提示注入文本，进入模型前后都要有边界。

---

## 2. 产品范围与用户流程

### 2.1 数据源文档

**目标**：接入数据源后，快速得到一份可读、可审核、可通过 MCP 复用的数据源说明。

流程：

1. 在数据源详情页选择「生成文档」，可限定 schema / 表范围（默认全部可见 schema，受上限约束）。
2. 平台采集元数据，生成确定性骨架：数据源概览、表清单、每张表的列/主键/索引/外键/估算行数/现有掩码列。
3. 如启用 AI，对每张表补充「用途、关键字段、使用注意事项」；AI 失败时保留确定性内容并标记 `ai_error`。
4. 用户在平台上预览、编辑草稿；确认后发布。
5. 外部模型通过 MCP 读取**已发布**文档；草稿永不暴露。
6. 表结构变化后，平台能标记「文档可能过期」，由用户决定是否重新生成。

文档内容边界：

- 允许：schema/表/列名、类型、可空、默认值、主键、索引、外键、列注释、估算行数、已配置掩码的列名与策略。
- 禁止：行数据、样例值、连接串、用户名/密码、SSH 密钥、模型 API Key。
- 每张表 Markdown 默认上限 16 KiB；单次发布总量上限建议 2 MiB，超出截断并标记。

### 2.2 敏感字段掩码建议

**目标**：减少人工逐列配置，但不把安全判断完全交给模型。

流程：

1. 在「列脱敏」抽屉点击「智能建议」。
2. 平台读取元数据（列名、类型、注释、是否主键、所在表），运行确定性规则；可选再让 AI 判断歧义字段。
3. 返回建议列表：列名、出现位置、建议策略、置信度、理由、来源（规则 / AI）、现有策略。
4. 管理员勾选后应用；只写入选中的列，未选中的现有掩码保持不变。
5. 写入后由现有 `McpRouter::dispatch` 出口生效，下一次工具调用即掩码。

**默认不自动应用。** 原因：

- 掩码按列名全局生效，同名不同表会一起被掩码；误判可能让正常查询缺列。
- 漏判会形成「已开启脱敏」的错误安全感。
- AI 只能提供建议，最终责任仍在管理员。

后续如要自动应用，只允许租户显式开启，并限定为「高置信度、精确列名规则」；必须有 dry-run、审计和回滚入口。

---

## 3. 总体架构

### 3.1 模块边界

| 模块 | 职责 | 变更 |
|---|---|---|
| `platform-admin` | 文档/建议 REST API、生成编排、审核发布、审计 | 新增 handlers；不改现有 SQL 执行 / 掩码出口 |
| `platform-storage` | 文档版本、表级文档、指纹、发布状态；迁移 `023+` | 新增 repo |
| `platform-mcp-server` | 构造 `db://<ds>/docs` 与表级文档资源内容；保持 §12.1「内容构造唯一位置」 | 扩展 `McpCatalog`，不复制元数据逻辑 |
| `platform-core` | 文档只读查询 trait / DTO（供 mcp-server 与 storage 解耦） | 新增轻量 trait 与类型 |
| `platform-server` | 装配文档 repo 到 catalog；启动时清理僵死生成任务 | 装配改动 |
| `frontend` | 数据源详情文档页、草稿编辑/发布、掩码建议抽屉 | 新增页面/组件；不引入新 npm 依赖 |

不把文档生成放进 `platform-gateway` 的请求路径：文档是管理面行为，生成失败或模型超时不能影响 MCP 工具调用。

### 3.2 存储模型（建议）

迁移 `023_datasource_docs.sql`：

```sql
CREATE TABLE datasource_doc_revisions (
    id                TEXT PRIMARY KEY,
    tenant_id         TEXT NOT NULL,
    datasource_id     TEXT NOT NULL,
    status            TEXT NOT NULL CHECK (status IN ('generating','draft','published','archived','failed')),
    source_fingerprint TEXT NOT NULL,
    overview_md       TEXT NOT NULL DEFAULT '',
    table_count       INTEGER NOT NULL DEFAULT 0,
    truncated         BOOLEAN NOT NULL DEFAULT FALSE,
    generator         TEXT NOT NULL CHECK (generator IN ('deterministic','ai')),
    model             TEXT,
    prompt_version    TEXT,
    error             TEXT,
    created_by        TEXT,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    published_at      TIMESTAMPTZ,
    published_by      TEXT
);

CREATE INDEX datasource_doc_revisions_lookup
    ON datasource_doc_revisions (tenant_id, datasource_id, created_at DESC);

-- 每个数据源最多一个已发布版本；发布时旧版本转 archived。
CREATE UNIQUE INDEX datasource_doc_one_published
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'published';

-- 同一数据源同时只允许一个生成中的任务。
CREATE UNIQUE INDEX datasource_doc_one_generating
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'generating';

CREATE TABLE datasource_doc_tables (
    revision_id   TEXT NOT NULL REFERENCES datasource_doc_revisions(id) ON DELETE CASCADE,
    schema_name   TEXT NOT NULL,
    table_name    TEXT NOT NULL,
    table_type    TEXT,
    summary       TEXT NOT NULL DEFAULT '',
    content_md    TEXT NOT NULL,
    PRIMARY KEY (revision_id, schema_name, table_name)
);
```

要点：

- `schema_name` 用空串表示「无 schema / 默认 schema」，避免分区键可空。
- 发布版本**不可编辑**；编辑已发布内容时复制为新草稿。
- 保留最近 10 个版本或 90 天，超出归档/清理；第一版可只保留最近 10 个。
- `source_fingerprint` 对以下内容做稳定哈希（排序后）：schema、表名、表类型、列名、类型、可空、默认值、主键、列注释、索引、外键；**不纳入** `estimated_rows` 等易变统计，避免每次行数变化都判过期。

### 3.3 生成管线

1. **授权与锁**：`datasource:write` + 数据源级 grant；用 PostgreSQL advisory lock 或 `one_generating` 唯一索引保证同源单任务。
2. **采集**：`list_schemas` → 每个 schema `list_tables` → 每页最多 200 张表调用 `inspect_metadata`；总上限沿用 100 schema / 2,000 表，超出 `truncated=true`。
3. **确定性骨架**：生成数据源概览和每表 Markdown；不调用模型。
4. **可选 AI 增强**：按表分批（建议每批 5–10 张），发送结构化元数据与严格 JSON 输出要求；校验字段、长度、策略白名单；失败重试后降级。
5. **落草稿**：写入 revision + 表级文档，状态 `draft`；生成中状态 `generating`。
6. **审核发布**：人工预览/编辑；发布时事务内旧 `published` → `archived`，新版本 → `published`。
7. **过期检测**：用户点击「检查是否过期」或重新生成时重算指纹；MCP 读取不做实时元数据探测，避免延迟和连接依赖。

**异步与恢复**：

- API 返回 `202` + `revision_id`；前端轮询 `GET /docs/revisions/{id}`。
- 进程崩溃后，启动 sweeper 将超过 30 分钟仍为 `generating` 的记录标为 `failed`（错误 `generation interrupted`），允许重新生成。
- 生成并发上限建议每进程 1 个文档任务、每租户 1 个，避免大库元数据扫描与模型调用叠加。

### 3.4 MCP 暴露

只暴露**已发布**内容，不暴露草稿、生成错误、模型输入。

| URI | mimeType | 内容 |
|---|---|---|
| `db://<ds>/docs` | `application/json` | 已发布版本索引：`revision_id`、`generated_at`、`stale`、`overview_md`、`tables:[{schema,table,table_type,summary,uri}]` |
| `db://<ds>/table/<schema>/<table>/doc` | `text/markdown` | 该表已发布文档 |

- 授权：与现有资源一致——先判租户归属，再判数据源 grant，再判 `datasource:read`；跨租户 404，拒绝 403。
- 无已发布文档：`resources/read` 返回 404；不返回空文档冒充已发布。
- 列表语义：`db://<ds>/docs` 可作为固定资源对所有可见数据源展示，读取时 404 表示尚未生成；表级文档作为 resource template 展示。若评审认为「列表不应出现 404 资源」，后续增加进程内已发布存在性缓存，但不在第一版引入多副本一致性问题。
- 不新增 MCP tool。生成动作只在 Web/管理 API，避免外部 Agent 触发模型费用。
- 现有 `analyze_table` prompt 保留；文档资源用于稳定上下文，prompt 用于临时深入分析，两者不互斥。

### 3.5 掩码建议引擎

#### 输入

- 每个 schema/表/列：`schema`、`table`、`column`、`data_type`、`nullable`、`primary_key`、`comment`。
- 该数据源现有 `column_masks` 与绑定策略的生效集合（只读，用于显示「当前策略」）。
- 不读取行数据；不调用 `sample_data`。

#### 确定性规则（第一版主体）

建议维护一份可配置规则表（代码内常量或租户设置），至少覆盖：

| 信号 | 例 | 建议策略 | 置信度 |
|---|---|---|---|
| 秘密类列名 | `password`、`passwd`、`pwd`、`token`、`secret`、`api_key`、`access_key`、`private_key` | `null` | 高 |
| 证件/账户类 | `id_card`、`id_no`、`ssn`、`passport`、`bank_card`、`card_no`、`cvv` | `null` | 高 |
| 联系方式 | `email`、`mail`、`phone`、`mobile`、`tel` | `partial` | 高 |
| 姓名/地址 | `full_name`、`real_name`、`address`、`street` | `partial` | 中 |
| 出生日期 | `birthday`、`date_of_birth`、`birth_date` | `partial` | 中 |
| 注释命中 | 列注释含「手机号 / 身份证 / 邮箱 / 密码 / 银行卡」等 | 按命中类别 | 高 |

规则要求：

- 使用完整词边界或 `_` 分段匹配，避免 `username` 被 `name` 误伤、`token_count` 被 `token` 误伤。
- 主键、外键、时间戳、金额、状态码默认不自动建议，除非注释明确命中。
- 同一列命中多条规则时取最强策略：`null` > `full` > `partial`，并保留全部理由。

#### 可选 AI 判断（第二版）

- 只对规则未命中或信号冲突的列调用模型；输入列名、类型、注释、所在表名。
- 输出严格 JSON：`{strategy, confidence, reason}`；策略必须在 `full/partial/null` 内，超出则丢弃该条。
- AI 建议置信度最高只能到「中」，不能单独触发自动应用。
- 模型不可用、超时、输出非法时，只返回规则结果。

#### 按列名聚合

因为 §25 按列名生效，建议必须先聚合：

- 同一列名出现在多张表：合并为一条建议，列出所有 `schema.table`，策略取最强。
- UI 显示「将影响 N 张表的同名列」；存在同名列但敏感度不同时，标记「冲突」。
- 应用时只写 `column_masks` 的列名，无法只作用于单表；这是现有契约的已知限制，不假装支持表级掩码。

#### 应用

- 第一版只写数据源级 `column_masks`（`PUT` 语义的合并版），不改共享 `mask_policies`，避免影响其他绑定数据源。
- 已存在的本地掩码：未被选中的保持；被选中的按建议值覆盖。
- 审计记录 `datasource.mask_suggestions.apply`，只记录列名、策略、来源、操作者，不记录数据值。
- 不自动应用；后续自动应用必须新契约、租户开关、dry-run 与回滚。

---

## 4. API 建议（未冻结）

> 以下形状在实施 PR 中先写入 `interfaces.md` 新小节并冻结，再动代码。编号建议 §54（数据源文档）、§55（掩码建议）、§56（AI provider，若需要）。本节不是契约。

### 4.1 文档

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| GET | `/api/v1/datasources/{id}/docs` | `datasource:read` | 已发布版本元数据 + 最近草稿/生成状态 + `stale` |
| POST | `/api/v1/datasources/{id}/docs/generate` | `datasource:write` | `202 {revision_id,status}`；body 可限定 `schemas` / `tables` / `language` / `use_ai` |
| GET | `/api/v1/datasources/{id}/docs/revisions/{revision_id}` | `datasource:read` | 版本详情 + 分页表级文档列表 |
| GET | `/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}` | `datasource:read` | 单表文档 |
| PUT | `/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}` | `datasource:write` | 仅 `draft` 可改 |
| POST | `/api/v1/datasources/{id}/docs/revisions/{revision_id}/publish` | `datasource:write` | 发布草稿；旧发布版本归档 |
| POST | `/api/v1/datasources/{id}/docs/revisions/{revision_id}/archive` | `datasource:write` | 归档草稿/失败版本 |

错误语义：

- 跨租户 / 未知数据源：404。
- 数据源级 grant 拒绝：403。
- 同源已有 `generating`：409。
- 版本状态不允许编辑/发布：409。
- 范围为空或超过上限：400（`truncated` 由服务端截断并标记，不静默）。
- 模型未配置但 `use_ai=true`：409 或 503（建议 409 `ai_not_configured`，不把配置问题伪装成服务故障）。
- 模型超时：任务仍可落确定性草稿，`generator=deterministic`、`error=ai_timeout`。

### 4.2 掩码建议

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| POST | `/api/v1/datasources/{id}/mask-suggestions` | `datasource:read` | body `{schemas?, tables?, use_ai?}`；返回建议列表，不写状态 |
| POST | `/api/v1/datasources/{id}/mask-suggestions/apply` | `datasource:write` | body `{items:[{column,strategy}]}`；合并写入 `column_masks`，审计 |

建议项形状：

```json
{
  "column": "email",
  "occurrences": [
    { "schema": "public", "table": "users", "data_type": "text", "comment": "用户邮箱" }
  ],
  "suggested_strategy": "partial",
  "current_strategy": null,
  "confidence": "high",
  "source": "rule",
  "reason": "column name matches email; comment confirms contact information",
  "conflict": false
}
```

- `POST` 只读元数据，不写库、不写审计；`use_ai=true` 时允许慢请求，但必须有超时与 `truncated`。
- `apply` 只接受 `full/partial/null`，列名 trim + 小写；未知列或空列 400；跨租户 404。
- 应用后返回最新 `column_masks` 列表，前端复用现有抽屉状态。

### 4.3 AI provider（建议分阶段）

**P1（推荐）**：平台级 OpenAI-compatible 配置，默认关闭，只通过环境变量：

- `PLATFORM_AI_ENABLED=false`
- `PLATFORM_AI_BASE_URL`
- `PLATFORM_AI_MODEL`
- `PLATFORM_AI_API_KEY`
- `PLATFORM_AI_TIMEOUT_SECS`（建议 60）
- `PLATFORM_AI_MAX_TABLES_PER_RUN`（建议 50）
- `PLATFORM_AI_MAX_INPUT_CHARS`（建议 200k）

不在数据库存 API Key；不支持租户自定义 URL，避免 SSRF。配置缺失时 `use_ai=true` 明确报错，确定性功能不受影响。

**P2（后续）**：租户级 provider 配置与加密 API Key。若做，必须：

- 复用 `CredentialCipher`，新增 scope `tenant-ai`，AAD 绑定 `tenant_id`；
- 主密钥轮换覆盖该 scope（与 TOTP 同模式）；
- `settings:manage` 才能配置；
- 禁止任意 URL，只允许平台允许的 provider 列表。

---

## 5. 前端设计

### 5.1 数据源文档

- 数据源详情页新增「AI 文档」入口（Tab 或抽屉均可，建议 Tab，便于长文编辑）。
- 状态区：未生成 / 生成中 / 草稿 / 已发布 / 可能过期 / 失败；显示生成时间、模型、是否截断。
- 生成表单：schema/表范围、语言（默认跟随 UI，建议 `zh-CN`）、是否使用 AI；显示上限与预计范围。
- 审核：左侧表清单，右侧 Markdown 编辑（`textarea` 或 `<pre>` 预览）；不引入新 Markdown 渲染依赖，避免 XSS 与锁文件变更。
- 发布：二次确认，提示「外部 MCP 客户端将立即可见」。
- 过期提示：展示指纹变化，提供「重新生成」；不自动覆盖已发布内容。

### 5.2 掩码建议

- 现有 `ColumnMaskDrawer.vue` 顶部增加「智能建议」按钮。
- 建议表：列名、影响表数、建议策略、当前策略、置信度、理由、冲突标记；支持全选/按置信度筛选。
- 应用按钮只写选中的列；应用后刷新现有掩码表。
- 冲突提示必须直白：「列脱敏按列名生效，将影响所有表的同名列」。
- AI 开关默认关闭；开启时显示模型与耗时提示。

### 5.3 i18n 与样式

- 新增中文 / 英文成对 key；不允许只加一侧。
- 复用 ant-design-vue / unocss；不新增 npm 依赖。
- 文档内容按纯文本展示，若未来要 Markdown 渲染，必须单独做 XSS 评审。

---

## 6. 实施切片（建议 4 个 PR）

### P0：本计划（docs-only）

- 产出本文；在 `docs/sql-editor-plan.md` 标注「AI widget 不做，AI 辅助转向数据源文档/掩码建议」。
- 不改 `interfaces.md` 冻结段，不写 `progress.md` 已实现条目。

### P1：确定性文档内核（backend + contract）

> 状态：2026-11-30 已落地（后端；前端/MCP/AI 未做）。证据见 `docs/progress.md §7 #141`。

- 先冻结 `interfaces.md §54`（文档 API、状态机、权限、错误码、上限）。
- 迁移 `023_datasource_docs.sql` + `platform-storage` repo + 真 PG 测试。
- `platform-admin` 生成编排（确定性骨架）、草稿/发布 API、审计、生成 sweeper。
- 不接 LLM；`generator=deterministic`。
- 验收：真 PG16 生成/发布/归档/跨租户/并发生成 409；指纹变化标记过期。

### P2：MCP 文档资源 + 前端

> 状态：2026-12-01 已落地。证据见 `docs/progress.md §7 #142`。

- `platform-core` 文档查询 trait；`platform-storage` 实现；`McpCatalog` 注入。
- 新增 `db://<ds>/docs`、表级文档模板；真实 gateway/admin 用例：草稿不可见、发布可见、跨租户 404、无文档 404。
- 前端文档 Tab：生成、进度、审核编辑、发布、过期提示。
- e2e：生成确定性文档 → 编辑 → 发布 → REST 镜像可读；MCP 由 gateway 测试覆盖。

### P3：掩码建议（规则版）

> 状态：2026-12-01 已落地。证据见 `docs/progress.md §7 #143`。

- 先冻结 `interfaces.md §55`。
- 规则引擎 + 列名聚合 + 只读建议 API + 合并应用 API + 审计。
- 前端「智能建议」；应用后复用现有掩码生效链路。
- 明确默认不自动应用；反向用例证明「生成建议不写 `column_masks`」。

### P4：AI 增强

> 状态：2026-12-01 已落地（全局 env、默认关闭）。证据见 `docs/progress.md §7 #144`。

- AI provider 配置（第一版全局 env）+ prompt 版本 + 严格 JSON 校验 + 超时/重试/降级。
- 确定性文档仍可独立工作；AI 失败只标记 `ai_error`。
- 可选 AI 掩码判断，置信度上限「中」，不参与自动应用。
- 测试用本地 mock HTTP server；不在 CI 调真实外部模型。

> 如果希望更快看到 AI 效果，可把 P4 的「文档 AI 增强」并入 P1，但建议先让确定性内核和发布/MCP 链路稳定，再接模型。

---

## 7. 验证矩阵

### 7.1 文档-only（P0）

```bash
git diff --check
grep -rnE '^(<<<<<<<|=======$|>>>>>>>)' docs README.md || true
# 检查本文引用的文件/小节真实存在
rg -n '^## (12|25|37|52|53)\.' docs/interfaces.md
```

纯文档 PR 按 `team-collaboration.md §10.4` 只跑 docs-ci；PR body 记录上述命令输出。

### 7.2 后端（P1–P4）

```bash
export PATH=/root/.cargo/bin:$PATH
export CARGO_NET_OFFLINE=true
cd backend
cargo fmt --all --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo check --workspace --all-targets --offline
cargo test --workspace --offline
```

真 PG16：

- `platform-admin --test datasource_docs_http`：生成/发布/归档/过期/跨租户/并发 409/无权限 403。
- `platform-storage --test datasource_docs_repo`：版本唯一发布、级联删除、指纹稳定、状态机。
- `platform-admin --test mask_suggestions_http`：规则命中、列名聚合、只读不写、应用合并、跨租户、未知策略 400。
- `platform-gateway --test rmcp_resources`：文档资源读取、草稿不可见、跨租户 404。

### 7.3 前端

```bash
corepack pnpm --dir frontend verify
# 受影响 e2e：数据源文档生成/发布、掩码建议应用
```

### 7.4 反向用例（必须「去掉改动就变红」）

| 回退改动 | 变红用例 |
|---|---|
| 去掉文档 `status='published'` 过滤 | 草稿不被 MCP 读取用例 |
| 去掉 tenant_id 条件 | 跨租户文档 404 用例 |
| 发布时不归档旧版本 | 唯一发布索引 / 发布后旧版本不可见用例 |
| 去掉指纹计算 | 表结构变化后 `stale=true` 用例 |
| 掩码建议生成时直接写 `column_masks` | 「建议接口不写库」用例 |
| 应用时整体替换而非合并 | 「未选中现有掩码保留」用例 |
| 去掉列名聚合 | 同名列跨表影响范围用例 |
| 接受策略白名单外的 AI 输出 | 非法策略被丢弃用例 |
| AI 失败时不落确定性草稿 | `ai_timeout` 降级用例 |

---

## 8. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 元数据进入外部模型 | 表名/注释泄露业务信息 | 默认关闭；租户显式开启；只传元数据；不传行值/连接串；provider 固定；审计生成行为 |
| AI 幻觉 | 文档描述错误，误导模型 | 确定性骨架为基础；AI 内容标记来源；人工审核后发布；保留 prompt 版本 |
| 文档过期 | 模型按旧结构回答 | 指纹 + `stale` 提示；发布时记录指纹；手动/后续定时重生成 |
| 注释提示注入 | 模型输出被注释操纵 | 元数据作为不可信数据分隔；严格 JSON 输出；丢弃超纲字段；不执行模型输出中的任何 SQL |
| Markdown XSS | 管理台脚本注入 | 第一版纯文本/textarea 展示；如需渲染必须引入消毒与评审 |
| 大库扫描/模型费用 | 生成慢、费用高 | 100 schema/2,000 表上限；每任务表数/字符数上限；单源单任务；分批与超时；截断标记 |
| 掩码误判 | 正常列被掩码/敏感列漏掩 | 默认只建议；显示影响范围与理由；人工确认；高置信度规则优先；不做自动应用 |
| 列名粒度 | 同名不同表一起掩码 | UI 明示；建议按列名聚合；不接受「仅本表」的假承诺 |
| 多副本生成 | 重复任务/重复费用 | `one_generating` 唯一索引 + advisory lock；sweeper 清理僵死任务 |
| MCP 文档过大 | 客户端上下文膨胀 | 表级资源 + 索引；单表/总量上限；截断提示 |
| 模型供应商不可用 | 生成失败 | 确定性内容仍可发布；`ai_error` 标记；不阻塞主流程 |

---

## 9. 待确认决策（建议默认值）

| 决策 | 建议默认 |
|---|---|
| 是否做编辑器内 AI widget | **不做**；本计划替代 |
| 模型 provider | OpenAI-compatible，平台级 env，默认关闭；租户级后置 |
| API Key 存放 | P1 只放 env secret；不写库、不进前端 |
| 文档语言 | 每次生成可选，默认 `zh-CN`；英文可后续补 |
| 是否自动重新生成 | 默认不自动；显示 `stale`，用户确认后重生成 |
| 是否要求审核后发布 | 是；AI 内容不得直接进入 MCP |
| 掩码建议是否自动应用 | 默认否；后续仅高置信度精确规则 + 租户显式开关 |
| 是否采样数据辅助判断 | 否；只读元数据 |
| 文档保留策略 | 最近 10 个版本或 90 天，先到者为准 |
| 是否暴露掩码列给 MCP | 建议只列「已掩码列名 + 策略」，不返回值；可配置关闭 |

---

## 10. 验收标准（DoD）

- 接入任一 PG/MySQL/SQLite 数据源后，可在平台生成确定性文档草稿；大库受上限约束且明确标记截断。
- 草稿可编辑、发布、归档；同一数据源只有一个已发布版本；旧版本发布后自动归档。
- MCP 只读资源能返回已发布文档索引与表级文档；草稿、失败版本、跨租户数据不可见。
- 数据源表结构变化后能显示「可能过期」，不会静默把旧文档当成最新。
- 掩码建议能按列名聚合、给出策略/置信度/理由；生成建议不写库；应用只写选中列且保留未选中现有掩码。
- 无模型配置时，确定性文档与规则建议可用；AI 失败有降级，不阻塞主流程。
- 所有新增管理写操作有审计；文档与建议不包含行数据、凭证或模型 Key。
- 反向用例逐条可复现，去掉关键条件后用例变红。
