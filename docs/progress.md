# DataAIGateway 开发进度

> 更新日期：2026-11-04 · 对应 `main`：**M12「可售性与合规」已收口**——A1 变更审计与回滚（v1/v2/v3/v3b）、A2 权限点拆分、A3 令牌吊销、B4 列脱敏（含策略试算）、C1 备份恢复、E1 审计回放（E1a/E1b）、E2 权限试算 + 跨租户只读汇总 + 支持访问、E3 用量可见；**M11 亦已全部收口**（B1/B2/B3/C2/C3/A4/D1/D2/D4）；**v5 数据面（P2/P2b）已交付**（`runtime.role` + PG 咨询锁选主 + Helm `dataPlane` 拆分）；**2026-11-01 CI 优化批次已并入**（`skipIfModify` / 镜像层缓存 / pnpm store / trivy 库落节点卷 / 发布缓存 `mode=max` 带回退）。逐条证据见 §6 与 §7（#14–#62）。
> 历史基线（按批次倒序）：M10 第二波 P0-3 外部 MCP 联邦（§18.3，§7 #14）· M10 第一波 `20b9071` 租户硬边界 / `e2b0649` API Key / `13b26bf` Agent 密钥页 / `2653cd9` 契约 §18 · PR #64 迁移独立 Job + Helm/HPA · PR #63 供应链门禁转阻断 + SBOM · `ae20950` M9 第二波 · `a748644` M9 第一波 · `cbe31d4` M8 · `ab169eb` M7 · `c115130` M5+M6 · `d9ac06f` 历史基线。
> 本文档描述**当前实际可用的功能**，与代码/流水线逐条核对过；未完成项集中在文末「已知限制与未完成」。
> 变更流程：一律走 PR 合并、**禁止直推 `main`**（见 `docs/interfaces.md §14.1 #17`）；等待/轮询用**固定 30s**（见 §14.1 #16）。

---

## 1. 一句话总览

面向 AI Agent 的数据库接入平台：**在平台上注册数据源 → 自动暴露为 MCP 工具**，Agent 通过统一的 MCP 端点访问数据库；平台提供凭证隔离、只读 SQL 守卫、多租户、限流、审计与可视化管理界面。

**交付形态**：一个**即开即用的多架构镜像**（内置前端静态站点 + 后端 API/MCP + nginx），部署只需 `docker-compose.yml` + `.env`（+ PostgreSQL）。

---

## 2. 架构与模块

```
backend/  Rust workspace（9 crate）
├─ platform-core         统一错误 / 领域类型 / 配置模型 / 热重载（对外契约，全平台依赖）
├─ platform-datasource   凭证解析、PG/MySQL/SQLite 适配器、连接池注册表、健康检查
├─ platform-mcp-server   只读 SQL 守卫（AST）+ 六个 MCP 工具 + 结果截断 + 资源/提示词目录（McpCatalog）
├─ platform-auth         JWT / Argon2id / RBAC
├─ platform-storage      平台元数据持久化（PostgreSQL）
├─ platform-gateway      MCP 传输、鉴权/限流/审计中间件、路由、外部联邦
├─ platform-admin        管理 REST API（/api/v1/*）
├─ platform-server       单进程装配：三个监听 + 优雅关闭 + 指标
└─ platform-cli          运维命令行

frontend/ Vue 3 + TypeScript + Ant Design Vue + Pinia + Vue Router + ECharts + vue-i18n
deploy/   单镜像制品构建（Dockerfile.allinone / nginx / entrypoint）
config/   默认配置 default.yaml
```

运行端口：

| 端口 | 用途 |
|---|---|
| 8080 | 容器内 nginx：SPA + `/api`、`/mcp` 反向代理（CI5b-1a 起非 root 运行；宿主机同样映射 8080） |
| 3000 | 管理 API `/api/v1/*` |
| 3001 | MCP Streamable HTTP `/mcp` |
| 15020 | Prometheus `/metrics`（默认仅回环） |

进程角色（`runtime.role`，`interfaces.md §35`）：`all`（缺省）= 3000 + 3001 + 15020，行为与旧版一致；`control` = 3000（完整管理 API）+ 15020；`data` = 3000（**仅探针面**，只有 `/api/v1/health` 与 `/api/v1/system/check`）+ 3001 + 15020。`data` 的主备由 PG 咨询锁 `dataaigateway:dataplane` 选主：standby 不监听 3001，`/system/check` 的 `leader` 项失败 ⇒ 503 ⇒ 摘流量；丢锁即刻关闭监听（watch，不等下一个 tick）。

默认部署为**单副本**（`role=all`；`docker-compose.yml`、手写 k8s 清单与 Helm 缺省值一致）。控制面 N 副本与数据面主备的开启方式、验证程度与边界见 README「部署形态」以及 §7 #63–#65。

---

## 3. 后端功能

### 3.1 数据源管理（platform-datasource / platform-admin）

- 支持 **PostgreSQL / MySQL / SQLite**；连接信息、连接池参数、只读开关、允许 schema 列表。
- **凭证模型（默认「账号 + 密码」）**：前端默认 **`password` 模式**——管理员填数据库账号密码，明文仅入站、由服务端 **AES-256-GCM 加密后落库**（`CredentialRef::Encrypted`，写入迁移 `005_encrypted_credentials.sql` 的 `credential_enc` / `key_version` 列）。GCM 的 AAD 绑定数据源 id，故密文不可跨源重放；每次加密用全新随机 nonce，同一口令在不同数据源下密文不同。
- **`env` / `vault` / `k8s` 三种外部引用已降为「高级」可选**（收进表单的「高级」折叠区，用于不落平台密文的场景）：`env`（环境变量）、`vault`（HashiCorp Vault，自动识别 KV v1/v2 并按 key 取值）、`k8s`（Kubernetes Secret）。`inline` 明文默认被拒，可通过 `PLATFORM_ALLOW_INLINE_CREDENTIALS=true` 开启测试模式（默认关闭，生产环境必须关闭）。以上形态均**禁止明文落库**。
- 连接池**启动时创建、每 30s 对账**（非按请求）：所有租户的 enabled 数据源统一加载；指纹（`key_version` + `credential_ref` + 连接参数 + `pool_config` + `readonly` + `allowed_schemas`）变化、新启用或启动注册失败时重建并替换 handle，删除/禁用时移除（`interfaces.md §9.5.1`）。注册表为内存 `DashMap`，支持健康检查（不可达返回 unhealthy 而非 panic）。
- 每次查询设语句级超时（PG `SET LOCAL statement_timeout` / MySQL 只读事务 + `MAX_EXECUTION_TIME` / SQLite tokio 超时）。

### 3.2 MCP 能力（platform-mcp-server / platform-gateway）

- **只读 SQL 守卫**（基于 `sqlparser` AST，非关键字黑名单）：仅放行单条只读语句（`SELECT`/`SHOW`/`EXPLAIN`），**递归检查 CTE/子查询内的写操作**，拒绝 `SELECT ... INTO`、危险函数（`pg_sleep`/`pg_read_file`/`dblink`/`load_extension` 等）。
- **十一个只读工具**：`list_schemas`、`list_tables`、`describe_table`、`execute_query`、`sample_data`、`search_schema`、`search_schema_page`（分页，§8.4）、`inspect_metadata`（按表聚合元数据，§41）、`sample_tables`（批量采样，§42）、`table_stats`（表统计，§43）、`schema_snapshot`（无状态快照，§44）。
  对 Agent 暴露名为 `<数据源ID>_<工具名>`（如 `demo_list_tables`），按租户可见性过滤。**M10 P0-1 起先做租户硬边界（`handle.tenant_id == ctx.tenant_id`）再走授权**，跨租户一律 404；`resources/*`、`prompts/get` 同规则（`interfaces.md §18.1`）。
- 结果截断：默认最多 1000 行 / 5MB，超限标记 `truncated`。
- **`describe_table` 现含**（§15.2）：列注释 `comment`、`foreign_keys`（含真实约束名）、`estimated_rows`（**估算**，来自 PG `reltuples` / MySQL `TABLE_ROWS`；SQLite 无此能力则为 `null`）。
- **七个工具声明 `output_schema`**（§16.2）：`tools/list` 报文携带 `outputSchema`，与真实 `structured_content` 形状一致（查询类含 `columns`/`rows`/`row_count`/`truncated`/`duration_ms`；`describe_table` 含 §15.2 新字段），便于 Agent 稳定解析。
- **schema 白名单真生效（M11 B1，2026-10-28，`interfaces.md §8.3`）**：`execute_query` 在只读守卫之外增加**关系级 schema 检查**——AST 中每个限定名（`schema.table`，MySQL 三段取倒数第二段）必须在数据源的 `allowed_schemas` 内，否则 `SqlRejected`；`pg_catalog` / `information_schema` 等系统 schema 在空白名单下**默认拒**，显式列入才放行。`list_schemas` / `search_schema` 只返回白名单内 schema；三个方言的 `list_tables` / `describe_table` / `sample_data` 的 `schema` 参数统一走 `guarded_schema`（SQLite 此前完全忽略）。
- **特权写工具（M12，§20；P2b 2026-10-28）**：第七个工具 `<datasource_id>_execute_statement`，独立**写池**，四重门（全局 `mcp.privileged_write_enabled` → 数据源 `write_enabled` → `db:write` → **显式配置且启用**的策略），多语句按顺序执行；TCL 默认 400，打开 `mcp.session_transactions_enabled` 后可按 §20.5 用平台签发的 `transaction_id` 显式开启 / 提交 / 回滚（空闲 60s、总时长 600s、单源并发上限，超限 409）。
- **按工具治理策略**（interfaces v2 §10）：`enabled` 关闭则工具**从 `tools/list` 消失**且直接调用得 404；`confirm_required` 要求调用带 `{"confirm": true}` 否则 409；`max_rows`/`max_bytes`/`timeout_secs`/`qps` **覆盖全局默认**。未配置策略的工具行为完全不变。
- 传输：**Streamable HTTP（3001，独立监听）** 与 **stdio**；每个 MCP 请求需带 `Mcp-Method` 头与 `params._meta` 协议版本。
- **resources / prompts**（interfaces v2 §12，D3 决策）：`resources/list`、`resources/templates/list`、`resources/read`、`prompts/list`、`prompts/get` 五个方法均已实现并在真实 3001 传输上实测通过。资源为每个可见数据源的 `db://<id>/schemas`、`db://<id>/tables` 与 DDL 模板；提示词为 `analyze_table`、`explain_query`。授权复用 §11：资源按数据源层 + `datasource:read`，提示词渲染额外按参数 `datasource_id` 判数据源层。**注意：`resources/read` 与 `prompts/get` 需带 `Mcp-Name` 头**（SEP-2243）。
- **外部 MCP 联邦**：可登记外部 MCP 目标并把其工具合并暴露（前缀区分）、远端不可达自动剔除、支持热刷。

### 3.3 认证与权限（platform-auth / platform-gateway）

- 复合鉴权链：**JWT（HS256）→ API Key（SHA-256）→ OAuth2/JWKS**（带 TTL 缓存的 JWKS、按 `kid` 选 key、校验 `iss`/`aud`）。**M10 P0-2 起 MCP 端口（3001）接受 `Authorization: Bearer pk_...`**：`CompositeSdkAuthProvider` 按前缀分流，每请求查库（吊销即时生效），`AuthInfo.user_id` 留空（Agent 不冒充人）。密钥用 `POST /api/v1/api-keys` 或 `platform-cli api-key issue` 签发，明文仅创建时返回一次（`interfaces.md §18.2`）。
- RBAC 三角色：`admin`（全部）、`operator`（读写数据源、看审计）、`viewer`（只读）。
- **权限判定单一来源**（interfaces v2 §11）：`platform-core::GrantStore::authorize(ctx, kind, target)`；gateway 的 `McpRouter` 与 admin 的所有 handler（统一走 `AdminState::authorize(ctx, Permission)`）调用同一处，不再各自读 `Role::can_*`。
- **按租户的角色授权覆盖**：表 `role_grants`，`kind ∈ {datasource, tool, operation}`；`allow = false` 可收窄单点权限。`tool` 层同时作用于 `tools/list`（工具消失）与调用（403）。**未配置任何授权的租户行为与三角色矩阵完全一致**（穷举测试锁定）。
- 登录 `admin/<密码>` 返回 JWT；口令用 **Argon2id** 哈希存储。
- **多租户登录（BE1，2026-10-17，契约 `interfaces.md §4.1`）**：`POST /api/v1/auth/login` body 新增**可选** `tenant`；缺省 / null / 空白一律回落 `AdminState.default_tenant`（非硬编码字符串），旧客户端行为不变。认证改为按 `(tenant, username)` 查（`users` 表已有 `UNIQUE(tenant_id, username)`，**无需改表**）；`tenant` 不存在、用户不存在、口令错误三者返回**相同的 401**，租户 id 词法非法也走同一 401、不单独 400——不让响应成为租户存在性探针。
- **登录面限速（BE1）**：`LoginRateLimiter`（`handlers/auth.rs`，`DashMap` 固定窗口）键为 `(客户端 IP, username)`，**10 次 / 60 秒**，超限 **429**；登录成功即清除该键计数（不惩罚正常用户输错）。放在 admin 而非 gateway，因为 `ToolGovernor` 只覆盖 MCP 路径。
- **RBAC 增 `tenant:manage`（BE2，2026-10-17）**：`Permission` 由 5 个扩到 **6 个**（wire `tenant:manage`），回退矩阵**仅 admin**，但可经 `operation` 授权显式授予 operator/viewer；`handlers/tenants.rs` 不再借用 `settings:manage`。契约见 `interfaces.md §11.1`。
- **RBAC 权限点拆分（A2，2026-10-28）**：新增 `user:manage` / `role:manage`（`Permission` 7→9），users / roles 端点不再共用 `settings:manage`；改自己角色、改自己角色的授权均 409。契约见 `interfaces.md §21`（见 §7 #30）。
- 鉴权后注入 `TenantContext`（tenant/role/datasource 白名单），所有工具调用按租户隔离。

### 3.4 限流与审计（platform-gateway / platform-storage）

- **限流在工具调用路径上统一生效**：`McpRouter::dispatch` 上的 `ToolGovernor` 先查全局 QPS、再查按数据源 QPS（各自一个令牌桶，存于 `DashMap`）。admin API 与 MCP 两种传输都经过这里，故判定只有一处、不会漂移。超限返回 **429**（`GatewayError::RateLimited`，payload 为耗尽的数据源 id；全局桶为 `__global__`）。
- QPS 值**每次调用实时读取热重载配置**，所以 `PUT /api/v1/settings` 改 `rate_limit.*`（或直接改配置文件）都**立即生效、无需重启**；`per_datasource_qps = 0` 表示关闭按数据源限流。
- **计数在进程内（多副本注意）**：令牌桶与每日配额计数都在进程内存（`platform-gateway/src/middleware/rate_limit.rs`、`ToolGovernor`），N 个副本时全局实际 QPS 上限 ≈ **N × 配置值**，扩缩容还会重置桶。生产缺省单副本；需要严格全局上限时按「目标值 / N」下调 `rate_limit.global_qps`，共享令牌桶未排期（完整边界见 §7 #63）。
- **审计**：每次工具调用（含被守卫拒绝、被限流的失败调用）落一条 `audit_logs` 记录——租户/用户/工具名/数据源/参数/行数/耗时/状态（`ok` / `error` / `rejected`），由 `StorageAuditSink` 写入；`audit.enabled = false` 时不写。审计为 best-effort：写库失败只记日志，不影响调用结果。
- 查询侧：分页 + 按时间、工具名、状态、数据源筛选；支持 **CSV 导出**。

### 3.5 管理 API 一览（platform-admin，统一响应 `{code,data,message}`，成功 `code=0`）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/v1/auth/login` | 登录，返回 `{token, role, tenant_id, expires_at}`；body 为 `{username, password, tenant?}`（**BE1**：`tenant` 可选、缺省 `default`，失败一律 401，限速 10 次/分/`(IP,username)` → 429） |
| GET | `/api/v1/auth/userinfo` | 当前用户（token 会话刷新时使用） |
| GET | `/api/v1/dashboard/summary` | 仪表盘聚合（`days` 1..=90、缺省 7；`datasource:read`，仅本租户；口径见 `interfaces.md §33`）—— M11 D1，2026-10-29 |
| GET | `/api/v1/usage` | 用量聚合（按天 / 工具 / 数据源；`days` 1..=90、缺省 7；`datasource:read`，仅本租户）—— M12 E3，见 `interfaces.md §24` |
| GET | `/api/v1/datasources` | 数据源列表（按 type/status/keyword 筛选，分页 `{items,total,page,page_size}`） |
| POST | `/api/v1/datasources` | 注册数据源（id 被其它租户占用 ⇒ **409**，固定 message；见 `interfaces.md §40`） |
| GET/PUT/PATCH/DELETE | `/api/v1/datasources/{id}` | 详情（GET）/ 更新（PUT）/ 启停状态（PATCH）/ 删除（DELETE） |
| POST | `/api/v1/datasources/{id}/test` | 已存在数据源的连通性测试（返回 `status/latency_ms/error`） |
| POST | `/api/v1/datasources/test` | 未保存数据源的连通性测试（表单「测试连接」，body 同创建入参） |
| GET/PUT | `/api/v1/datasources/{id}/column-masks` | 列脱敏策略读写（`datasource:read` / `datasource:write`；`PUT` 整体替换，空数组 = 清空；跨租户 404）—— M12 B4，见 `interfaces.md §25.3` |
| POST | `/api/v1/datasources/{id}/column-masks/preview` | 掩码策略试算（`datasource:read`；`value` ≤ 256 字符，与调用出口共用同一实现）—— 见 `interfaces.md §25.8` |
| GET/PUT/DELETE | `/api/v1/tags[/{name}]` | 租户标签：列表（`datasource:read`）/ 改名（404/409）/ 删除（引用中 409，`?force=true` 级联解绑）；`datasource:write`—— §36.2 |
| GET/POST | `/api/v1/mask-policies` | 脱敏策略集列表 / 创建（`datasource:read` / `datasource:write`）—— §37.2 |
| GET/PUT/DELETE | `/api/v1/mask-policies/{id}` | 读取 / 整体替换 / 删除（被绑定 409）—— §37.2 |
| GET/PUT | `/api/v1/datasources/{id}/mask-policy` | 读取 / 绑定或解绑策略集（`{policy_id: string|null}`；跨租户 404）—— §37.2 |
| GET | `/api/v1/mcp/tools` | 当前租户可见工具列表（**被策略禁用的工具不出现在列表中**） |
| POST | `/api/v1/mcp/tools/{name}/call` | 调用工具（`{"arguments": {...}}`；`confirm_required` 的策略要求带 `confirm: true`，否则 409） |
| GET | `/api/v1/mcp/tools/{name}/policy` | 单个工具的合成后策略（未配置则回全局默认） |
| PUT | `/api/v1/mcp/tools/{name}/policy` | 覆盖单个工具的治理策略（admin；`enabled`/限额/`confirm_required`/`qps`；无 DELETE，填默认值即恢复） |
| GET | `/api/v1/mcp/resources` | 可见资源与资源模板（`{items, templates}`） |
| POST | `/api/v1/mcp/resources/read` | 读取一个 `db://…` 资源（body `{"uri"}`） |
| GET | `/api/v1/mcp/prompts` | 提示词模板列表（含 arguments） |
| POST | `/api/v1/mcp/prompts/{name}/render` | 渲染提示词（body `{"arguments"}`） |
| POST | `/api/v1/mcp/sql/precheck` | SQL **只读预检**（不执行）：`{datasource_id, sql}` → `{allowed}` 或 `{allowed:false, reason}`；判定复用 `guard_sql`；数据源不存在 → 404。空串/语法错误返回裁决式 `allowed:false`（§15.1） |
| GET/POST/DELETE | `/api/v1/mcp/external[/{id}]` | 外部 MCP 目标管理 |
| GET/POST | `/api/v1/users` | 用户列表（**支持 `page`/`page_size`，返回 `{items,total,page,page_size}`**；FE1 起前端走服务端分页）/ 创建用户（admin）—— ✅ **已实现（B1，2026-10-15）**，见 `interfaces.md §5.3` |
| PATCH | `/api/v1/users/{id}/role` | 修改用户角色（admin；防最后一个 admin 被降级）—— ✅ **已实现（B1，2026-10-15）** |
| DELETE | `/api/v1/users/{id}` | 删除用户（admin；防自删、防最后一个 admin 被删）—— ✅ **已实现（B1，2026-10-15）** |
| GET | `/api/v1/users/{id}/permissions` | 权限试算（`user:manage`，仅本租户，404 不泄露存在性；返回生效 operations + 可见 tools，只读、不审计）—— M12 E2，见 `interfaces.md §27.1` |
| POST | `/api/v1/users/{id}/tokens/revoke` | 吊销该用户全部已签发令牌（`user:manage`，204、幂等；下一个请求即 401）—— M12 A3，见 `interfaces.md §23.3` |
| GET/POST | `/api/v1/api-keys` | Agent 密钥列表 / 签发（`settings:manage`，按租户隔离；明文仅创建时返回一次）—— M10 P0-2，见 `interfaces.md §18.2` |
| DELETE | `/api/v1/api-keys/{id}` | 吊销 API Key（`settings:manage`；204，吊销即时生效） |
| GET/POST | `/api/v1/tenants` | 租户列表（分页）/ 创建（**仅 `default` 租户 admin**）—— ✅ **已实现（B4，2026-10-15）**，见 `interfaces.md §5.4`；权限点已由 `settings:manage` 换为 **`tenant:manage`（BE2，2026-10-17）** |
| GET/PATCH/DELETE | `/api/v1/tenants/{id}` | 读取 / 改名 / 删除（默认**仅空租户**；`?cascade=true&confirm=<id>` 可显式级联并先归档审计，见 `interfaces.md §5.4.1`；`default` 禁删）；同样走 `tenant:manage` |
| GET | `/api/v1/audit/logs` | 审计查询（分页 + 筛选） |
| GET | `/api/v1/audit/logs/export` | 审计 CSV 导出 |
| GET | `/api/v1/admin-changes` | 管理员变更审计列表（`audit:read`，仅本租户，`created_at DESC`，可按 `action` 精确筛选 + 分页）—— M12 A1，见 `interfaces.md §22.3` |
| POST | `/api/v1/admin-changes/{id}/rollback` | 回滚一次已记录变更（权限按动作映射，见 §22.4；不可回滚 400 / 已回滚 409 / 跨租户 404） |
| GET/PUT | `/api/v1/settings` | 受管设置读写（白名单：`rate_limit.global_qps`、`rate_limit.per_datasource_qps`、`audit.enabled`、`ui.theme`；**BE3 起另接受前缀 key `audit.retention_days.<tenant_id>`**，见 §7.6） |
| GET/PUT | `/api/v1/roles/{role}/grants` | 角色授权读写（admin；`PUT` 为整体替换，空数组=回到默认矩阵；`admin` 角色不可改写，返回 400） |
| GET | `/api/v1/health` | 健康检查（由 platform-server 挂载；liveness 探针） |
| GET | `/api/v1/system/check` | 自检（**未认证**、只读；五项 + v5 的 `leader` 项，任一失败 503；readiness 探针）—— M11 C3 / v5 P2，见 `interfaces.md §31` / §35 |
| GET | `/api/v1/platform/tenants/overview` | 跨租户**只读计数**汇总（`tenant:manage` **且**调用者属 `default` 租户，非默认租户 403；`/platform/*` 只放只读）—— M12 E2 切片 2，见 `interfaces.md §29` |
| POST/GET | `/api/v1/platform/support-sessions` | 开 / 列支持访问只读窗口（同 §29 守卫；`reason` ≥ 8 字符、`ttl_secs` 60..=3600）—— M12 E2，见 `interfaces.md §30` |
| DELETE | `/api/v1/platform/support-sessions/{id}` | 吊销**本人**的支持会话（不存在 / 已吊销 / 非本人一律 404；204） |

### 3.6 平台存储（platform-storage，PostgreSQL）

20 个迁移（`001_initial`–`020_data_cleanup`），表：`tenants`、`users`、`datasources`、`audit_logs`、`api_keys`、`settings`、`external_mcp_targets`、`tool_policies`、`role_grants`、`tool_usage_daily`、`admin_changes`、`column_masks`、`support_sessions`、`platform_state_version`、`tenant_tags`、`mask_policies`、`mask_policy_rules`；启动时自动迁移并创建 `default` 租户。`PLATFORM_SKIP_MIGRATE=1` 时只校验不迁移，schema 落后即拒绝启动（§7 #27）；schema 超前默认也拒绝，`PLATFORM_ALLOW_SCHEMA_AHEAD=1` 可放行。

### 3.7 运维命令行（platform-cli）

| 命令 | 说明 |
|---|---|
| `datasource add / list / test` | 注册、列出、探测连通性（复用平台的注册表与凭证解析） |
| `user add / list` | 建用户（Argon2id 哈希）、列用户 |
| `api-key issue / revoke / list` | 签发（明文仅打印一次）/ 吊销（幂等）/ 列出 Agent 密钥（永不回显明文）—— §18.2 |
| `credential reencrypt --from-version N` | 主密钥轮换：重加密旧版本密文并递增 `key_version` |
| `config validate` | 校验配置文件（无效时非零退出） |
| `audit purge --older-than-days N [--archive-dir DIR] [--dry-run] [--tenant ID]` | 审计保留清理（先归档后删除；`0` 拒参；缺省跑全局批）—— §17.5 |
| `db migrate` | 应用迁移 + 种子 `default` 租户（幂等；k8s 迁移 Job 用，配 `PLATFORM_SKIP_MIGRATE=1`）—— §19.2 / §7 |
| `db status [--json]` | 只读报告 schema 落后 / 超前（退出码 0 / 2 / 1）—— §19.2 |
| `db backup --out DIR` / `db restore --from FILE --force` | 逻辑备份（dump + `MANIFEST.txt`，含 sha256）/ 就地恢复（`--force` 必填）—— §26 |
| `replay seed / run / capture` | 审计回放的种子库 / 回放 / 从审计日志捕获 fixture（退出码 SKIP>FAIL>PASS）—— §28 |

### 3.8 运维与可观测（platform-server）

- 单进程三监听、SIGINT/SIGTERM **优雅关闭**。
- 配置热重载（文件变更后重新校验并原子切换）。
- **运行时状态版本化与后台单一写者（`interfaces.md §34`，2026-10-30，PR #160–#162）**：`platform_state_version` 每类快照一行，写路径在**同一事务**里 `version + 1`；其它副本每 **30s**（固定间隔）比对版本，**严格变大才**重载 → 跨副本收敛上界 30s，写请求所在副本仍即时生效。后台任务按作用域拆分（`§34.2`，**2026-11-01 修订**）：**全局副作用**（审计保留清理）由 PG 咨询锁 `dataaigateway:worker` 选主、全局仅一个执行者；**进程本地状态**（连接池 reconcile / 事务 reaper / 联邦快照刷新）**每副本都执行**，否则 standby 与 follower 会永久陈旧。指标 `platform_background_leader{lock}` 只表示全局写者，`sum(...) by (job) == 0` 持续 5m 触发 `BackgroundWriterMissing`。**简化**：未实现 NOTIFY 加速（契约未要求，纯 30s 轮询）。
- Prometheus 指标（前缀 `platform_`，共 13 个 family）：`platform_mcp_requests_total` / `platform_mcp_request_duration_seconds`（MCP 调用量与耗时）、`platform_datasource_health` / `platform_datasource_key_version` / `platform_datasource_pool_reload_total`（健康、主密钥代次、30s 对账重建）、`platform_background_leader`（后台写的选主状态）、`platform_query_rows_dropped_total`（行/字节预算截断）、`platform_privileged_statements_total` / `platform_privileged_transactions_total`（特权写与会话事务）、`platform_federation_refresh_total`、`platform_token_rejected_total`（`reason` = `missing_user` / `version_mismatch`）、`platform_audit_purged_total`（含 `tenant` label）、`platform_build_info`。
- **首个管理员引导**：设置 `PLATFORM_BOOTSTRAP_ADMIN_PASSWORD` 且用户不存在时自动创建 admin（幂等，便于开箱登录）。

---

## 4. 前端功能（Vue 3 + TS）

| 路由 | 页面 | 已实现内容 |
|---|---|---|
| `/login` | 登录 | 账号密码登录、token 持久化、失败提示；**BE1 起含可选「租户」输入**（`data-testid="login-tenant"`，缺省 `default`，zh-CN/en-US 同步） |
| `/dashboard` | 仪表盘 | 4 个统计卡（数据源总数/活跃连接/今日调用/平均延迟）+ ECharts 近 7 天调用折线 + 健康列表 + 最近审计；**M11 D1 起统计改接 `GET /dashboard/summary`**（不再由浏览器拉 500 条审计现算），**M12 E3 起增「工具调用排行（本租户）」卡片**（`GET /usage`） |
| `/datasource` | 数据源管理 | 列表（类型/状态/关键词筛选、分页）、启停开关、**测试连接**（显示真实失败原因，不健康项 hover 可看原因）、新增/编辑抽屉（按类型动态字段 + 凭证类型 **password（默认）** / env / vault / k8s + 连接池参数 + schema 白名单，含环境变量名格式校验；inline 明文仅后端受 `PLATFORM_ALLOW_INLINE_CREDENTIALS` 控制，前端不提供入口）、**行操作「列脱敏」抽屉**（M12 B4，2026-10-29：读 / 写列级掩码策略 + 策略试算，e2e `19-column-masks.spec.ts`） |
| `/datasource/:id` | 数据源详情 | 详情展示 + 测试连接 |
| `/mcp-tools` | MCP 工具 | 工具按数据源分组、**按 JSON Schema 渲染的动态参数表单**、调用结果展示、Schema 浏览器 |
| `/tool-policies` | 工具策略 | 选数据源 → 列该源 **7 个工具**（6 个只读 + `execute_statement`，`DATA_SOURCE_TOOLS`）→ 每行启用开关 + `max_rows`/`max_bytes`/`timeout_secs`/`qps`/**`daily_quota`（§10.2，空 = 不限额，填 0 前端拦截）** + 二次确认开关，支持「保存」与「恢复默认」（仅 admin） |
| `/mcp-resources` | 资源浏览 | 列出可见资源与资源模板，点击读取并按 mimeType 展示（JSON 美化 / SQL 原文） |
| `/mcp-prompts` | 提示词 | 按 `PromptSpec.arguments` 生成表单（必填校验）→ 渲染 → 展示 role + 消息正文 |
| `/mcp-external` | 外部 MCP 目标 | 列表（名称/传输方式/地址/状态）、新增抽屉（name/url/enabled）、删除（仅 admin）。**M10 P0-3（2026-10-28）起传输固定 `http`**：类型上锁死为 `'http'`，表单不再提供选择；e2e 见 `16-mcp-external.spec.ts` |
| `/mcp-debug` | 调试与联调 | 调用模板（**存 localStorage**，`dai.toolTemplates.v1`）保存/加载/一键复现；生成 stdio 与 HTTP 的 MCP 客户端配置片段（含协议版本与 `Mcp-Name` 提示）；按当前地址生成可复制的 Agent Skill（SKILL.md，含安装说明） |
| `/audit` | 审计日志 | 时间范围/工具/状态筛选、分页、CSV 导出（blob 下载） |
| `/settings` | 系统设置 | 主题设置、限流参数（全局/按数据源 QPS）读写后端 settings；**`per_datasource_qps` 可填 0 = 关闭按数据源限流**（2026-10-28，D4）。该页保存此前因请求体形状错误一直 422（见 §7 #17），已同批修复 |
| `/roles` | 权限矩阵 | 选角色（operator/viewer，**admin 不可改写**）→ 增删改 `datasource`/`tool`/`operation` 三类授权 → 保存（整体替换）或「恢复默认矩阵」（仅 admin） |
| `/users` | 用户管理 | 列表（**FE1 起服务端分页**，不再 `page_size:100` 静默截断）/ 创建 / 改角色（**FE3 起二次确认**，失败回滚）/ 删除（仅 admin；含「不可自删」「最后一个 admin 不可降级/删除」提示）；**M12 补两项**：权限试算抽屉（`/users/{id}/permissions`，只读展示 role / tenant / 生效 operations / 可见 tools）与吊销会话（二次确认 → `/users/{id}/tokens/revoke`），e2e `20-users-permissions.spec.ts` |
| `/api-keys` | Agent 密钥 | 列表（名称 / 角色 / 数据源范围 / 状态 / 创建时间）、新建（**一次性明文弹窗**，仅创建时返回）、吊销（二次确认）—— M10 P0-2（2026-10-28，PR #71 / #73）；e2e `15-api-keys.spec.ts` |
| `/admin-changes` | 变更审计 | 列表（时间 / 操作者+角色 / 动作 / 对象 / 状态）、`action` 筛选、详情 before/after、可回滚项二次确认后回滚、已回滚标记；`platform.tenant_overview` 标为「读操作」—— M12 A1（v2 2026-10-28、v3/v3b 2026-10-29） |
| `/platform` | 平台概览 | 按租户展示 9 个只读计数字段、`days` 7/30/90 切换重拉、空态与错误态；**仅 `default` 租户 admin 可见，403 渲染为权限边界提示**；每行「支持访问」开窗（时长 15/30/60 + 理由 ≥ 8 字符）—— M12 E2 切片 2 / 支持访问（2026-10-29，PR #133 / #140） |
| `/tenants` | 租户管理 | 列表（分页）/ 新建 / 改名 / 普通删除 / **级联删除**（M9：危险弹窗 + 逐字符输入租户 id + 归档路径/行数提示；`default` 行两个删除入口禁用）—— 普通删除/租户 CRUD 为 B4（2026-10-15），级联入口为 M9（2026-10-27，PR #53） |
| `/403`、`404` | 错误页 | 无权限 / 未找到 |

> **M9 起**：`users` / `tenants` / `datasource` / `audit` 四页的列排序走**服务端**（`interfaces.md §2.1` 的 `sort_by/order`，非法值 400）；`roles` / `tool-policies` / `mcp-external` 等一次性拉全的列表仍客户端排序。

基础设施：axios 封装（统一响应解包、401 清 token 跳登录、403 提示）、路由守卫（白名单 + 角色校验 + 刷新时拉 `userinfo`）、Pinia stores（user/datasource/mcp/app/audit）、中英文 i18n（`zh-CN`/`en-US`，可见文本全部走 `$t`）。

> **2.3 / 2.4 升级（2026-10-14）**：`ToolInvoker` 现按完整 JSON Schema 映射控件（enum→Select、number+min/max→Slider、array→多值、date→DatePicker、嵌套→分组），SQL 字段为等宽输入并**防抖调用 `/mcp/sql/precheck` 实时标红**（不做语法高亮——不引入代码编辑器依赖），结果按 `{columns,rows}` 表格化并支持复制/导出 CSV，错误按 HTTP 码分类给处置建议。
> `SchemaBrowser` 升级为 数据源→schema→表→列 的树形导航 + 搜索，表详情展示 列（含注释）/主键/索引/外键/行数估算（新字段按可选防御性渲染），并保留 `sample_data` 联动预览。
> 审计页新增「回放到调用面板」入口。

> **§3.1/§3.2 设计基线与组件层（2026-10-14）**：新增 `src/theme/tokens.ts` + `src/theme/antd.ts` + `src/styles/tokens.css`（经 `a-config-provider` 注入，`main.ts` 引入），页面不再散写色值/尺寸；抽出共享组件 `AppListPage`（筛选栏+表格+分页+空态/错误态）、`AsyncState`、`FormDrawer`、`StatusTag`（沿用「单一来源」模式），并**已迁移 8 个页面**（datasource 列表/表单、audit、mcp-tools、tool-policies、roles、mcp-resources、mcp-prompts）；至 **M4-E（2026-10-15）复用页面增至 13 个**（见下）。
>
> 注：**外部 MCP 目标管理**前端页面已上线（`/mcp-external`），API 封装（`listExternal/createExternal/removeExternal`）与后端接口均已就绪。

> **M4-E UI 收口（2026-10-15）**
> - **E1 组件层迁移**：共享组件（`AppListPage` / `AsyncState` / `FormDrawer` / `StatusTag`）现已被 **13 个页面**复用，`dashboard` / `settings` / `datasource/:id`（详情）/ `mcp-debug` / `mcp-tools` 等此前未迁页面均已在基线接入；本批**无新增迁移改动**（E1 属基线已满足），仅补收尾打磨。
> - **E3 页面打磨**：数据源列表与审计页补**空态**（`datasource.emptyHint`「新建」CTA、`audit.emptyHint`「重置筛选」CTA，均走 i18n）。
> - **E4 响应式 / a11y**：`AppListPage` 新增 `scrollX` 透传（`audit` / `datasource` 列表传 `max-content` 横向滚动）；登录卡改 `width:100%` + `max-width:380px` + 容器 `padding` 做窄屏适配；`mcp-tools` / `mcp-debug` 栅格改 `:xs="24"`；工具项与 Catalog 命中项补 `role="button"` + `tabindex="0"` + Enter/Space 键盘触发 + `--app-focus-ring` `:focus-visible` 描边；对比度 token 提升（`--app-text-tertiary` 45%→55%、`--app-text-quaternary` 25%→45%，达 WCAG AA）。
> - 归属 `frontend/**`（M4-E）；`e2e/04-mcp-tools.spec.ts` 因新增 `scroll-x` 需排除 antd `ant-table-measure-row` 已同步调整。
>
> **M5 前端护栏（2026-10-17，`feat/m5-frontend-hardening`）**
> - **FE1 列表页分页 / 横向滚动统一**（`169771e`）：新增 `src/composables/useTableQuery.ts`——服务端分页（`page`/`page_size` 进、`{items,total}` 出，翻页与改页大小自动重拉，失败收拢为 `error`）+ `useClientPagination`（后端无分页参数的有界列表走内存翻页，行数变化时把当前页夹回有效范围）；`users` 接服务端分页（消除 `page_size:100` 导致的静默截断；「最后一个 admin」守卫改为独立全量计数，不随当前页漂移；删末行回退一页）；`mcp-external` 接客户端分页；`roles`/`tool-policies` 判定为条数有界、不分页；`AppListPage` 的 `scrollX` 默认改为 `'max-content'` → 7 个列表页统一横向滚动。**排序（sorter）未接入**：4 个列表端点契约只有 `page`/`page_size` + 各端点筛选，且均为固定 `ORDER BY`，没有可排序参数，需先改 `interfaces.md §2` 契约。
> - **FE2 请求失败在 UI 上可见**（`adb2752`）：`AppListPage` / `AsyncState` 的错误态由 `a-alert` 改为 `a-result status="error"` + 重试按钮（原来「失败 == 空表」无法区分）；新增 `src/utils/errorMessage.ts`（服务端 `message` 优先，保持 `AxiosError` 原对象抛出，以免破坏 `utils/mcpErrors.ts` 依赖的 HTTP 码分类）；`stores/datasource`、`stores/audit` 增 `error` 状态；7 个列表页全部绑 `:error` + `@retry`；`datasource/detail` 失败不再白屏；`dashboard` 顶部错误提示 + 重试；新增 i18n `common.retry`、`error.loadFailed`。
> - **FE3 危险 / 提权操作二次确认**（`a6eb6bb`）：`users` 改角色（等于提权）→ `Popconfirm` 且失败回滚 UI 状态；`tool-policies`「恢复默认」→ 确认后再 `PUT`；`mcp-debug` 删模板 → 确认。
> - **验证口径**：三个提交自述 `pnpm lint / type-check / build / format:check / stylelint` 全绿；**本批文档同步未复跑**（沙箱无 `node_modules`），逐条校验口径见 §6 表末行「本批文档同步的独立校验」。

---

## 5. 部署与 CI/CD

### 5.1 制品

- **单镜像、多架构**（`linux/amd64` + `linux/arm64`，多架构 manifest，`docker pull` 自动选择）：
  `docker.cnb.cool/scduan/dataaigateway/app:{latest,<tag>}`（2026-10-15 起由**推 Tag** 触发发布，见 §5.3）
- 镜像内含：后端二进制 + 前端静态资源 + nginx（容器内反代 `/api`→3000、`/mcp`→3001）+ 默认配置。

### 5.2 部署方式

```bash
# docker-compose.yml：直接拉制品镜像（默认，无需源码）
cp .env.example .env          # 设置 JWT_SECRET（必填）
docker compose up -d          # 界面 http://<host>:8080
```
- `docker-compose.dev.yml`：从源码构建（需要完整仓库）。
- `.env` 中所有变量都会注入容器（数据源「env」型凭证变量也写这里）。
- **Kubernetes**：手写清单 `deploy/k8s/`（单副本）或 **Helm chart `deploy/helm/dataaigateway/`**（CI5b-3，2026-10-27 起，支持 HPA）。两者二选一，迁移在独立 Job 里完成（`platform-cli db migrate`），应用带 `PLATFORM_SKIP_MIGRATE=1` 启动。详见 `README.md` §k8s 部署与 §2.4。

### 5.3 流水线（`.cnb.yml`）

| 事件 | 作业 | 内容 |
|---|---|---|
| PR | `backend-ci` | **`ifModify`**：`backend/**` / `config/**` / `.cnb.yml`，纯文档 PR 跳过；`cargo fmt --check` → `clippy -D warnings` → `test --workspace` → **`db-tests`（M9 新增）**：DinD 起 PG16，跑 `platform-storage --test {repos,state_version}` + `platform-admin` 的 **14 个** DB/HTTP suite（`tenant_api` / `audit_sink` / `sql_precheck_http` / `user_role_http` / `api_keys_http` / `tool_policy_http` / `admin_changes_http` / `token_identity_http` / `usage_http` / `column_mask_http` / `permission_preview_http` / `platform_overview_http` / `support_access_http` / `dashboard_http`）+ `platform-server` 的 `leader::tests` 与 `--test {schema_ahead,system_check,reencrypt_reconcile,per_replica_loops,state_convergence}`；**每个 suite 逐条断言「至少 1 passed」**（`run_suite`，防静默空跑），另保留建表数校验；**stage `container-tests`（2026-10-15 修复+收窄，2026-10-29 加 `statement_timeout_containers`）**：`cargo test -p platform-datasource --test containers --test describe_table_containers --test vault --test statement_timeout_containers -- --ignored`（testcontainers PG/MySQL/Vault；容器固定映射到白名单宿主端口 5432/8080/3001，见下注）；**stage `replay`（E1a，2026-10-29）**：独立 PG 5433 + 确定性 sqlite 种子 + 3 条只读回放用例，退出码 0/1/2 阻断 |
| PR | `e2e-ci` **（M4-C4 新增；t13 2026-10-15 缓存化）** | **`ifModify`**：`backend/**` / `frontend/**` / `config/**` / `.cnb.yml`，纯文档 PR 跳过；作业镜像 = `docker:cache`（`deploy/ci/e2e-cache.Dockerfile`：node20 + Rust 1.94 标准路径 + Chromium 及系统依赖 + 预热 node_modules / 后端 target）→ `hydrate` 回填 → 单 stage：起 PG → `cargo build -p platform-server -p platform-cli`（仅本仓 crate 重编）→ 起 `platform-server`（`PLATFORM_BOOTSTRAP_ADMIN_*` 免 cli 建号）→ 建 viewer → `pnpm e2e`（Playwright **22 spec / 47 用例**；`CI=1` ⇒ workers=1 串行）。**CI 内不再 apt/rustup/`pnpm install`/`e2e:install`** |
| PR | `frontend-ci` | **`ifModify`**：`frontend/**` / `.cnb.yml`，纯文档 PR 跳过；`pnpm install --frozen-lockfile --store-dir /workspace/.pnpm-store`（节点卷缓存平台无关 store，2026-11-01）→ `format:check` → `lint` → `stylelint` → `type-check` → `build` |
| PR | `docs-ci`（2026-10-27） | **`ifModify`**：`docs/**` / `README.md` / `**/*.md`；只做冲突标记 + 关键文档存在检查；纯文档 PR 唯一门禁（约秒级） |
| PR | `image-build-ci` | 实际构建制品镜像（防止 Dockerfile 回归）；**`ifModify`（2026-10-27 精确化）**：仅 `deploy/Dockerfile.allinone`、`deploy/entrypoint.sh`、`deploy/nginx.allinone.conf`、`config/**`、`.dockerignore` —— 即 Dockerfile 真正 COPY/依赖的输入；`deploy/k8s/**`、`deploy/prometheus/**`、`deploy/ci/**`、`Dockerfile.dev`、`docker-compose*.yml` 不再触发（它们不是该镜像的构建输入）。纯源码 PR 跳过。**PR 版（2026-11-01 起）= buildx + 只读 registry 层缓存**：`--cache-from type=registry,ref=<registry>/<repo>/app:latest`，**不给 `--cache-to`**（PR 令牌有 pull 无 push，写了会 `unauthorized: action: push`）；未命中即退化为完整构建。`.cnb.yml` 亦纳入本作业 `ifModify`（改坏该 stage 不必等到发版才暴露） |
| PR | `security-ci`（CI3，2026-10-26；**2026-10-27 起全部阻断**） | `ifModify`：依赖清单 / 构建定义 / 白名单文件变化时触发；**三个 stage 均阻断合并**：① `cargo audit`（未登记的 RUSTSEC advisory 即红，存量项在 `backend/.cargo/audit.toml`）；② `trivy fs`（vuln/secret/misconfig 的 HIGH·CRITICAL，`--ignore-unfixed` 只拦「有修复版本却没升」的，存量项在 `.trivyignore.yaml` 且带 `expired_at`）；③ `promtool`（M9，2026-10-27）校验 `deploy/prometheus/prometheus.yml` + `alerts.yaml`；④ `helm lint/template + kubeconform`（CI5b-3，2026-10-27）校验 `deploy/helm/dataaigateway` 三种形态 + 9 个手写清单的 **k8s 1.31 OpenAPI schema**（`-strict`，未知字段也判错），并有 2 个反向用例（HPA+RWO 必须渲染失败、拼错字段必须被 schema 拒绝） |
| PR | `coverage-ci`（CI4，2026-10-26） | `ifModify`：`backend/**` 变化时触发；`cargo llvm-cov --workspace` 输出 lcov + summary 并上传附件，**只看趋势、不设阈值**；M7 未触发，PR #47/#48 首次实跑通过 |
| tag push | `release-amd64`（原生 amd64 节点） | 构建推送 `<tag>-amd64` → **`trivy image` 阻断式扫描**（2026-10-27 起；`--ignore-unfixed` + `.trivyignore.yaml`，HIGH/CRITICAL 有修复版本即拦发布）→ `cnb:resolve`（**2026-10-15 起不再重跑 fmt/clippy/test**：已由 PR `backend-ci` 合并前把关，且本仓禁止直推 `main`） |
| tag push | `release-arm64`（原生 arm64 节点） | 构建推送 `<tag>-arm64` → `cnb:resolve` |
| tag push | `release-manifest` | `cnb:await` 两架构完成后 `buildx imagetools create` 合成多架构 manifest：`<tag>` 与 `:latest`；随后取不可变 digest，并**按架构各生成一份 CycloneDX SBOM**（`sbom-<tag>-{amd64,arm64}.cdx.json`，2026-10-27 起），与 `released-image.txt` 一并作为附件留档 |

> **2026-11-01 变更**：`auto_tag` / `sync-version` 已从 `.cnb.yml` **移除**——该作业挂在独立事件 `auto_tag` 下，手动推 tag 不触发（实测见 §7 #60），等于死代码。发布链只保留 `tag_push` 三段（amd64 / arm64 / manifest + SBOM），版本对齐改为发版后手工开 PR（`docs/release-runbook.md` §4）。

> **供应链门禁收紧 + SBOM（2026-10-27）**：`security-ci` 从「仅报告」转为**阻断合并**，发布侧补 SBOM 产出。
> - **先清存量，再收紧**：盘点时 `cargo audit` 报 **18** 条（7 个 advisory 多版本命中）、`trivy fs` 报 2 个依赖漏洞 + 6 个 misconfig。能升的先升（全部是精确升级，锁文件 +28/−28 与 +14/−5）：`ctutils 0.4.3→0.4.4`、`rustls 0.23.45→0.23.46`、`rustls-webpki 0.103.15→0.103.16`、`webpki-roots 1.0.9→1.0.10`、`webpki-root-certs 1.0.9→1.0.10`、前端 `body-parser 2.3.0→2.4.0`（express 5 的传递依赖，连带 `qs 6.16.0→6.16.1`）。**18 → 10 条（audit）/ 2 → 1 条（trivy fs）**。
> - **剩下 10 条为什么修不掉**：`reqwest 0.11.27` 被上游 `hashicorp_vault 2.1.1` 固定 → `hyper 0.14` / `hyper-rustls 0.24` → `rustls 0.21.12`、`rustls-webpki 0.101.7`、`webpki-roots 0.25.4`、`h2 0.3.27`；`jsonwebtoken 11.1.0` → `rsa 0.9.10`（RUSTSEC-2023-0071 **上游无修复版本**）、`p256 0.13` → `crypto-bigint 0.5.5`。换掉要等上游发版，故逐条登记进 **`backend/.cargo/audit.toml`**（每条注释写清被谁锁死；cargo-audit 会自动加载这个项目级配置）。
> - **trivy 白名单**：仓库根新增 **`.trivyignore.yaml`**（v0.60 的 yaml 格式，支持 `paths` 作用域 + `statement` + **`expired_at`**）——1 条依赖漏洞（rustls-webpki 0.101.7，与 audit 同一根因）+ 6 条 misconfig（5 条 DS002「Dockerfile 非 root」只覆盖构建期/dev 镜像，生产 `deploy/Dockerfile.allinone` 自 CI5b-1a 起已 non-root；1 条 KSV-0109 是 ConfigMap 里 `jwt_secret` 取值为环境变量占位符的**误报**）。全部 `expired_at: 2027-01-31`，到期自动重新报错。
> - **门禁语义**：漏洞类统一 `--ignore-unfixed` ——**只拦「上游已有修复版本却没升」**；上游尚无修复的不算本仓欠账（仍打印在报告里）。镜像扫描同口径，避免 base 镜像的无修复 CVE 卡死发布。
> - **SBOM**：`release-manifest` 新增一个 stage，对已合成的 `<tag>-amd64` / `<tag>-arm64` 各出一份 **CycloneDX**（`trivy image --format cyclonedx --image-src remote`，不依赖 Docker daemon），带非空校验，随 digest 作为 commit 附件留档（ttl 30）。按架构分开而非合并：CycloneDX 记的是 OS 包与架构相关的路径，合并会丢归属。
> - **本地实测（Docker + 真镜像）**：`cargo check --workspace --all-targets` 通过（升级后全量重编）；`pnpm install --frozen-lockfile` + `pnpm build` 通过；`trivy fs` **有白名单 exit 0 / 去掉白名单 exit 1**（证明门禁非恒真）；本地构建的 allinone 镜像扫出 **0 个有修复的 HIGH/CRITICAL**（debian 13.7，114 包）；SBOM 实测 CycloneDX 1.6 / 115 components / 262KB。**未验证**：CNB 流水线实跑（本沙箱无法执行）、arm64 原生构建与扫描。

> **M5 CI 韧性（2026-10-17，`ci/m5-resilience`）**
> - **CI1 全 stage `timeout` + e2e 启动类重试**（`f07d8fb`，`+76` 行）：`.cnb.yml` 共 **30 处 `timeout`**（PR 侧 `backend-ci` `10m/5m/5m/8m/8m/10m`、`frontend-ci` `8m/3m/3m/3m/5m/5m`、`image-build-ci` `12m`、`e2e-ci` `10m/5m/12m/5m/5m`；发布侧 `release-amd64`/`release-arm64` 放宽到 `25m`、`release-manifest` 到 `30m`），取值依据 PR #29–#33 的 `get-ci-timing` 实测；`e2e-ci` 的 3 个启动类 stage 加 **`retry: 1`**（共 3 处）。注意：声明 `timeout` 会同时顶替默认 10m 无输出超时，编译类 stage 输出连续、不会被误杀。
> - **CI2 失败产物留证**（`1ed67ce`，`+54` 行）：`e2e-ci` 新增 `failStages`——`pack e2e artifacts`（`playwright-report` 与 `test-results` 各自 `tar.gz`、附后端日志，并**恒写 `MANIFEST.txt`** 保证上传 glob 至少命中一个文件）→ `upload e2e artifacts`（`cnbcool/attachments` 上传为 **commit 附件**，`ttl: 30`、`allowFailure: true`）。打包脚本 `set -u` 且对缺失目录只留说明，打包失败绝不掩盖真实失败信号。

构建缓存：**跨节点 `docker:cache` 镜像**（`deploy/ci/backend-cache.Dockerfile` → `BACKEND_CACHE_IMAGE`；`deploy/ci/e2e-cache.Dockerfile` → `E2E_CACHE_IMAGE`；版本键 = 对应 Dockerfile + `backend/Cargo.lock` / `frontend/pnpm-lock.yaml`，**源码改动不重建**）+ 节点本地卷（`/workspace/backend/target`、`/workspace/frontend/node_modules`，copy-on-write；冷节点由 `hydrate` 从镜像回填）+ tag 发布的 buildx registry 缓存（按架构 `:buildcache-amd64` / `:buildcache-arm64`）。

> **变更（2026-10-15）：main 发布改为「仅 Tag 触发」**。删除 `main.push`，在 **`$` 兜底分支**下新增
> `tag_push`（仓库级事件与分支名无关，**不能**写在 `"*"` 通配分支——否则语义校验失败；见
> `docs.cnb.cool/zh/build/trigger-rule.md`）：**推送 Tag 才**构建/发布多架构镜像，镜像 tag 用 **Tag 名**
> （`tag_push` 事件下 `CNB_BRANCH` 即 Tag 名），并同时更新 `:latest`。**main 普通 push 不再构建/发布**；
> PR 门禁（`backend-ci` / `frontend-ci` / `image-build-ci` / `e2e-ci`）不变。发布方式：
> `git tag v1.0.0 && git push origin v1.0.0`。

> **CI 缓存优化（2026-10-15，PR #22 / #29）**：
> - **t7 `backend-ci`（#22）**：新增 `docker:cache` 镜像 `deploy/ci/backend-cache.Dockerfile`（固化 Rust 1.94 + 原生依赖 + Cargo registry + 预热 target），`fmt`/`clippy`/`test`/`container-tests` 均在该镜像内跑；冷节点由 `hydrate` 回填 target。稳态 `backend cache image` **1.3s（命中）**，`backend-ci` 由 5m34s 降至 ~1m。
> - **t13 `e2e-ci`（#29）**：新增 `deploy/ci/e2e-cache.Dockerfile`（node20 + Rust 1.94 + Chromium/系统依赖 + node_modules + 预热 target）；删 `toolchain` 段，CI 内不再 apt/rustup/`pnpm install`/`e2e:install`。实测 `e2e-ci` **5m56s → 2m53s**（`e2e` stage 4m55s → 1m54s；`e2e cache image` 42.1s 复用、首建 4m28s）。
> - **坑（#29 首轮两处失败，已修）**：① PR 上下文的 `CNB_TOKEN` 对制品库**无 push 权限** → `image-build-ci` 不能用 `--cache-to type=registry`；② 缓存镜像内 `node_modules` 经 `hydrate` 到作业卷后**不要再 `pnpm install`**——重装会丢平台相关的 optional 原生包（如 `@rolldown/binding-linux-x64-gnu`），Vite 起不来、e2e 挂。

> **M4-C4 变更（2026-10-15）**：PR 门禁新增 `backend-ci` 的 `container-tests` stage 与独立作业 `e2e-ci`（此前容器用例与 e2e **从不随 CI 执行**）；**首跑修复（`3e01805`）**：`e2e` stage 改 dash 兼容（`set -eu` + `if …; then break; fi`），`container-tests` 注入 `PLATFORM_TESTCONTAINERS_HOST=127.0.0.1`（配 `tests/support/mod.rs::host_override`，`7ff2296`）。⚠️ **CI 首跑仍未验证**（本沙箱无法执行 CNB 流水线）；兜底假设见 `.cnb.yml` 注释：① DinD 下作业容器经 `localhost:5432` 可达 PG（若为远程 `DOCKER_HOST` 需改指向 daemon 主机）；② CNB DinD 放行 testcontainers 随机端口（否则 `container-tests` 需移出门禁）。**首个触发这两项门禁的是 PR #17**（2026-10-15）：`container-tests` 因随机宿主端口不可达报 `PoolTimedOut`，已修复，见下。

> **CI 修复 + 去重（2026-10-15）**：
> ① `container-tests` 修复：CNB Runner 与本地沙箱一样**只放行白名单宿主端口**，testcontainers 的随机端口不可达 → `connect to seed: PoolTimedOut`。改为把 PG/MySQL/Vault 固定映射到**互不相同**的白名单端口（`PLATFORM_TESTCONTAINERS_{PG,MYSQL,VAULT}_PORT` = 5432/8080/3001，经 `tests/support::with_optional_port` 施加；未设则退回随机端口，本地照常）；Vault 就绪探针改为**容器内** healthcheck（原 `GET <get_host()>/sys/health` 在 DinD 打 172.x → `StartupTimeout`）。本沙箱实测：修前 2×`PoolTimedOut`，修后 **5/5 通过**。
> ② 去重：`container-tests` 收窄为只跑 `platform-datasource` 的 3 个容器测试二进制（不再 `--workspace -- --ignored` 空跑其余）；`image-build-ci` 加 `ifModify`；`release-amd64` 删掉与 PR 重复的 `toolchain`/`native-deps`/`fmt`/`clippy`/`test` 及相关 volumes/env。
> ✅ **PR #18 首跑验证通过（2026-10-15）**：`backend-ci` success（4m32s，`container-tests` 转绿）、`frontend-ci`/`e2e-ci` success、`image-build-ci` skipped（`ifModify` 生效）。Runner 白名单确认放行 5432 / 8080 / 3001。

> **Vault 宿主端口就绪（2026-10-27，PR #61）**：`container-tests` 的 Vault 用例在 runner `10.235.16.11` 上，容器已 healthy 却仍 `Connection refused`（`127.0.0.1:3001`；同 stage 的 PG/MySQL 用例正常通过）——容器内 healthcheck 只证明容器内 8200 在监听，**不证明宿主演射端口已接受连接**。修法：seed 之前先对 `get_host_port_ipv4(8200)` 得到的宿主演射端口做 TCP 重试（`tests/vault.rs::wait_for_host_port`，200ms 间隔、上限 30s，超时 panic 并打印端口），容器内 healthcheck 保留。**重跑验证 `cnb-sj5-1k5u00743`**：`backend-ci` stage-6 success（PG 2 / MySQL 2 / **Vault 1** passed）。

> **CI 优化（2026-11-01，PR #169 / #171 / #172；#170 为供应链修复）**
> - **过期构建自动跳过**：7 个 `pull_request` 作业统一加 `skipIfModify: true` —— 连推同一 PR 时旧流水线在开跑前被平台跳过，省额度并避免与 `copy-on-write` 卷并发写。
> - **all-in-one 层缓存**：`image-build-ci` 改用 buildx `--cache-from`（只读，无 `--cache-to`），来源 = `app:buildcache-amd64`（发布作业导出的真缓存体，`mode=min,image-manifest=true`）+ `app:latest`（兜底）。**实测修正**：指向 `app:latest` 时缓存清单被导入但 **CACHED = 0**（`cnb-sqh-1k6b4rab8-006`）——普通镜像不是缓存导出体；改指 `buildcache-amd64` 后 **CACHED = 3**、作业 265.9s（`cnb-3eo-1k6bi05og`）。`mode=min` 只含最终阶段层，rust 依赖编译层仍每次重编。加 `--progress=plain` 后 CI 日志可直接数 CACHED。
> - **前端 pnpm store 落节点卷**：只缓存平台无关的 store，不缓存 `node_modules`（原生 binding 与平台绑定，alpine/musl 与 glibc 混用会炸）。**CI 实测（2026-11-01，临时分支连跑 4 次）：冷 `downloaded 493` 21.2s / 20.8s，热 `reused 493, downloaded 0` 14.7s / 16.1s ⇒ 约省 6s（~28%）**。注意两点：① 卷是**节点级**，跨节点不共享——实测同一提交序列在第 3 次又回到冷态（换节点）；② 本地 `store` 命中接近 0.09s 是本地 registry 缓存造成的假象，不能当作 CI 预期。
> - **trivy 漏洞库落节点卷**：`TRIVY_CACHE_DIR=/workspace/.ci-cache/trivy`（复用该作业已有节点卷）。冷跑 65.3s（日志 `Downloading artifact`），**第二次运行 32.3s 且不再下载**（`cnb-3eo-1k6bi05og-004`）。
> - **发布侧缓存导出改 mode=max（#178）**：此前 `mode=min` 只导出最终阶段层，PR 侧只能命中 3 层；改 `mode=max` 可覆盖 rust 依赖编译层。因 2026-10-29 曾被制品库拒（PR #152），带**自动回退**：非 0 退出即用 `mode=min` 重跑并重推（同 tag 幂等），发布不受影响。
> - **供应链修复（#170）**：`follow-redirects 1.16.1 → 1.16.2`（CVE-2026-116689，HIGH）—— 否则任何改 `.cnb.yml` 的 PR 都会被 `security-ci` 拦红。
> - **复核后否决的三项**：① backend 三个 DB stage 拆分 —— 两作业各挂 `copy-on-write` target 卷、拿不到对方产物，拆分要重编测试二进制（+70s），净收益归零；② 发版 `versionBy` 指纹 —— 缓存镜像用 `cargo fetch --locked`，不同步 `Cargo.lock` 会直接构建失败，需发布工具产出独立指纹文件，属设计变更；③ release 的 `docker login` 去重与 trivy 扫 arm64 —— 前者是刻意的临时 `DOCKER_CONFIG`，后者在无 QEMU 的 amd64 runner 上无法执行。

> **变更（2026-10-14）**：main 流水线**不再构建/发布 dev 镜像**（原 `release-amd64` 内有一个
> `build dev image and push :dev` 阶段，已移除，`deploy/Dockerfile.dev` 本身保留）。
> 需要 dev 环境请本地构建：`docker-compose.dev.yml`（从源码构建）或
> `docker build -f deploy/Dockerfile.dev -t app:dev .`。

---

## 6. 测试与验收状态

| 项 | 状态 |
|---|---|
| `cargo fmt --check` / `clippy --workspace --all-targets -D warnings` | ✅ 干净 |
| `cargo test --workspace` | ✅ **2026-11-04 全量：503 passed / 0 failed / 7 ignored**（52 个测试二进制；移除旧 SDK 用例后；未设 `TEST_DATABASE_URL`，与 CI `test` stage 同口径）。2026-11-04 基线 525/7 同批真 PG16（`TEST_DATABASE_URL` + `--test-threads=1`）跑 **22 个 suite / 117 passed / 0 failed**，逐 suite 断言「≥1 passed」防静默跳过；`cargo fmt --all --check`、`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets -D warnings` 全绿（Docker `rust:1.94`，PG `postgres:16-alpine`）。历史记录：2026-10-15 全量 **288 passed / 5 ignored**；2026-10-29 `--lib` **306 passed**。**未覆盖**：`container-tests`（testcontainers PG/MySQL/Vault）仍默认 `#[ignore]`、需 Docker 显式 `--ignored`；只认显式 `TEST_DATABASE_URL` 的用例未设时自动跳过。 |
| 限流动态生效 / 审计落库 | ✅ 单测覆盖（qps 热改即时生效、4 类状态映射、审计脱敏写入）；`platform-admin/tests/audit_sink.rs` 在真实 PostgreSQL 上写入并回查通过 |
| 工具策略（§10） | ✅ 单测覆盖（策略合并/作用域、禁用→404、`confirm`→409、限额与超时覆盖、每工具 QPS 独立桶）；`platform-storage/tests/repos.rs` 在真实 PostgreSQL 上验证 upsert/作用域/`load_table` |
| 权限矩阵（§11） | ✅ 单测覆盖（**穷举三角色 × 全部权限（当前 9）**证明空表等价旧矩阵、显式 allow/deny、租户/角色作用域、未知 operation fail-closed、tool 层过滤 `tools/list`）；起真实服务端到端验证「授权写入即时生效、清空即回矩阵」 |
| resources / prompts（§12） | ✅ 单测 + **真实传输集成测试**（`platform-gateway/tests/rmcp_resources.rs`：rmcp 默认实现，2025 / 2026 双分支，真实 SQLite 数据源 + 真实 catalog 打 `resources/list|read`、`prompts/list`）；另起真实服务验证 REST 4 端点与 MCP 5 方法（含 `read` 返回 `{"schemas":["main"]}`、`get` 渲染真实列清单、被限缩的 viewer 渲染他源数据得 403） |
| 前端 `pnpm lint` / `pnpm build` | ✅ |
| 前端 e2e（Playwright，**22 spec / 47 用例**） | ✅ 2026-10-15 基线 24 passed / 2 skipped / 0 failed（13 spec）；最近一次整批 **42 passed / 0 failed**（PR #127，当时 20 spec）；其后新增 `21-platform-overview` / `22-support-access` 已在 `e2e-ci` 实跑通过（PR #133 / #140）。条件跳过仍存在且为预期：`03-encryption` 的直连 PG 断言需 `E2E_DB_CHECK`、`07-ports` 的 `/metrics` 断言需 `E2E_METRICS`、`10` 需有可用提示词 |
| `docker compose config`（两种 compose） | ✅ |
| 镜像构建 + 运行 | ✅ 多架构发布成功；容器 `healthy` |
| 端到端（真实 PostgreSQL 16） | ✅ 健康检查、自动迁移、登录、数据源注册、工具调用、只读守卫拒绝写操作、MCP `tools/list`/`tools/call`、`/metrics` 指标、引导建管理员 |
| CI | ✅ PR **七条**作业（`backend-ci` 含 stage `db-tests`/`container-tests` / `frontend-ci` / `docs-ci`（`ifModify`）/ `image-build-ci`（`ifModify`）/ `e2e-ci` / `security-ci`（`ifModify`，**2026-10-27 起阻断**）/ `coverage-ci`（`ifModify`，只报趋势）），均已缓存化；纯文档 PR 由 `ifModify` 跳过重作业；**发布改为 tag 触发**（3 条流水线）。首跑验证：**#18**（`container-tests` 转绿）、**#22**（后端缓存）、**#29**（e2e 缓存）、**#47/#48**（`coverage-ci` 首次实跑通过）、**#50**（`security-ci` / `image-build-ci` 通过）、**#61**（Vault 宿主端口就绪探测；`image-build-ci` 触发精确化后按预期 skipped） |
| M5 / M6 批次代码级验证（提交自述，**本批未复跑**） | 🟡 各 PR 提交时自述 `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` 与 `pnpm lint / type-check / build / format:check / stylelint` 均绿；本批无 cargo / node_modules，**不作「✅ 已通过」计**，合并前须由 lead 复跑 |
| 本批文档同步的独立校验（2026-10-26，T5） | 🔶 **仅静态校验（已验证）**：`.cnb.yml` 可被 `npx js-yaml` 解析（顶层键 `main`/`$`）、`timeout:` **30 处**、`retry: 1` **3 处**、`frontend/src` 内 `sorter` **0 命中**、`frontend/e2e` 当时为 **13 个 spec**（M7 后 14）、上文引用的文件与契约小节（`interfaces.md §4.1 / §11.1 / §17.1–§17.5`）均存在。**未验证**：`cargo test`、`pnpm verify`、CNB 流水线实跑（本沙箱**无 cargo**、无 `node_modules`） |
| **M8 批次代码级验证（2026-10-27，本地 Docker rust 1.94 + PostgreSQL 16）** | ✅ **本批复跑**：四分支 + 集成分支 `cargo fmt --check` / `clippy -D warnings` / `cargo check --workspace --all-targets` 全绿；单测 storage 20 / admin 44 / datasource 22 / storage 19；真实 PG：BE4 `tenant_cascade` 1 + `tenant_api` 10、BE5 `list_all_enabled` 1；FE5 `pnpm verify` 全绿；CI5 两个 compose `config` + 9 个 YAML 解析通过；PR #47–#50 的 `backend-ci` / `frontend-ci` / `e2e-ci`（按触发）均 success |
| **M9 第一波代码级验证（2026-10-27，Docker + PG16）** | ✅ PR #52–#54 全绿：`db-tests` 109.5s（storage 20 / tenant_api 10 / audit_sink 1 / sql_precheck 3；首次就绪判断失败已修为 TCP+重试）；`/tenants` 级联入口 `pnpm verify` + e2e 通过；单镜像非 root `image-build` 4m44s（首跑 `/var/cache/nginx` 缺失已修），`nginx -t` 以非 root + pid `/tmp` 通过 |
| **FE1 NULL 排序语义（2026-10-27）** | ✅ `sort::order_clause` 显式加 `NULLS LAST`：**NULL 恒排最后**，与 `order` 无关（PostgreSQL 默认是方向相关的：`ASC` 沉底、`DESC` 顶头）。契约见 `interfaces.md §2.1`。真实 PG 用例用 `audit_logs.result_rows`（唯一可空的可排序列）断言两个方向都是 NULL 沉底；**反向验证**：把 `NULLS LAST` 去掉重跑，`DESC` 用例立刻失败（结果是 `NULL → 50 → 5`），证明用例非恒真。顺带修掉一个既有 flaky 用例：`audit_repo_fetches_oldest_first_and_deletes_by_id` 原来用**全局** `fetch_older_than`，会被其它保留策略用例故意留下的过期行干扰，改为按租户读（`fetch_older_than_for_tenant`），脏库连跑两轮均 24/24 通过 |
| **k8s 静态校验补齐（2026-10-27）** | ✅ `kubeconform -strict -kubernetes-version 1.31.0`：手写清单 **9/9** + chart 三种渲染形态（28 个资源）全部 Valid；两个反向用例均按预期判红（HPA+RWO 渲染失败、`imagePullPolicyy` 拼写错误被拒）。kubeconform 无带 shell 的官方镜像，CI 里按 **版本 0.6.7 + sha256** 下载并校验（`sha256sum -c`）。**仍未验证**：真集群运行时行为（Pod Ready / NetworkPolicy 与探针 / HPA 扩缩）——**2026-11-04 决定暂缓**（开发环境无可用集群与 `kubectl`），见 §7 #64 |
| **Helm/HPA + 迁移 Job 验证（2026-10-27，Docker + PG16）** | ✅ `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` 全绿；真 PG16 端到端四步：① 未迁移 + `PLATFORM_SKIP_MIGRATE=1` **拒绝启动**并打印 pending 版本；② `platform-cli db migrate` 成功且**重复执行幂等**；③ 已迁移 + skip ⇒ 正常起服务、`/api/v1/health` 200、日志确认跳过迁移；④ 不带 skip（默认行为）同样正常。`helm lint` + `helm template` 三种形态（默认 / HPA+RWX / 精简）与 1 个反向用例（HPA+RWO 必须渲染失败）通过。**未验证**：真集群 `kubectl --dry-run=server` / Pod Ready / HPA 实际扩缩 |
| **供应链门禁 + SBOM 代码级验证（2026-10-27，Docker 29.6 + 真镜像）** | ✅ 依赖升级后 `cargo check --workspace --all-targets` 全绿；`pnpm install --frozen-lockfile` + `pnpm build` 通过；`cargo audit` 由 18 条降至 **0 条未登记**（10 条已登记 ignore，2 条 unmaintained 仅告警）；`trivy fs` 有白名单 **exit 0**、去掉白名单 **exit 1**；本地构建 allinone 镜像 `trivy image --ignore-unfixed` **0 个可修 HIGH/CRITICAL**；CycloneDX SBOM 实测 1.6 / 115 components。**未验证**：CNB 实跑、arm64 构建 |
| **M9 第二波代码级验证（2026-10-27，Docker + PG16）** | ✅ PR #57–#59 全绿：FE1 排序 `cargo fmt/clippy` 通过，真实 PG repos 22 / tenant_api 11，`pnpm verify` 通过；CI5b-2 的 8 个 k8s YAML 解析 + 30 项跨文件断言通过，image-build 5m1s；promtool 本地 config/rules 通过（6 条），CNB security-ci 实跑通过 |
| **M10 前端可达性（2026-10-28，PR #83 / #84）** | ✅ 两分支各跑一次 `corepack pnpm verify`（format:check / lint / stylelint / type-check / build）全绿；CI：`frontend-ci` 48–58s、`e2e-ci` **3m0s / 2m59s** 均 success（17 spec）。**过程中发现并修复两个真问题**：① ant-design-vue `InputNumber` 把 `data-testid` 透传到内部 `<input>`，spec 多套 `.locator('input')` 取不到 → 直接取 testid；② 设置页 `PUT /api/v1/settings` 一直 **422**（前端发扁平 key、服务端 DTO 要 `{settings:{...}}`），修复后保存可用。**未验证**：`per_datasource_qps=0` 的运行时限流行为（已有单测 `zero_per_datasource_qps_disables_the_per_source_limit`）。 |
| **M10 P0-3 策略端点收口（2026-10-28，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；新增 `platform-admin/tests/tool_policy_http.rs` **5/5**（联邦策略往返并回查 `tool_policies(tenant, target, bare_tool)`、含下划线的目标名按最长前缀拆分、数据源未知工具仍 400、跨租户目标不可寻址、非法/空工具名 400）；`platform-admin` 全部 test binary 通过（tenant_api 11、api_keys_http、sql_precheck_http、tool_policy_http 5）。**反向验证**：把 `resolve_qualified` 换回 `128cb53` 的旧实现后，联邦三例（往返 / 下划线 / 跨租户）立即 FAILED（`left: 400, right: 200`），恢复后 5/5 转绿——证明用例非恒真。**未验证**：CNB 流水线、e2e（本批无前端改动） |
| **M10 P0-3 联邦接线代码级验证（2026-10-28，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` 全绿（干净库）；`gateway` federation **9/9**、`storage` external_target_unique **2/2**、`storage` repos **24/24**（`--test-threads=1`）；前端 `pnpm verify` 通过。**反向验证**：①把 `list_tools` 的租户判定改回 `\|\| role == Admin` 后隔离用例必红（契约 §18.3 DoD，实现方自述已覆盖）；②删除 `uq_external_targets_name` 后并发同名用例变红（本批实测：输家不再 409、行数为 2）。**未验证**：`15-api-keys.spec.ts` 等 e2e 实跑（需完整栈）、CNB 流水线、真集群；`repos` 有两个**既有** retention 用例在默认并行下 flaky（main 基线同样 2/2 失败，见 §7 #15） |
| **M12 P2b 会话事务（2026-10-28，Docker rust 1.94 + 真 PG16 16.15）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` 全绿；`platform-mcp-server --test session_transactions` **11 passed / 0 failed / 1 ignored**（SQLite 真库：开关关闭仍 400 `TransactionControlUnsupported`、`BEGIN`→`COMMIT` 落库且只读池看不到未提交行、句柄在 COMMIT 后作废、`ROLLBACK` 全丢弃、语句失败自动回滚并 `state=aborted`、多语句含 TCL 400、嵌套 `BEGIN` 400、`SAVEPOINT` 无句柄 400、单源并发上限 409 + COMMIT 释放槽位、跨租户/跨用户句柄 404、空闲超时回滚且行不落库）；`privileged_write` **4/4** 不回归。**真 PG16**：`PLATFORM_TEST_PG=1 ... -- --ignored` ⇒ **1/1**（`BEGIN`+INSERT 后过 TTL ⇒ COMMIT 404 且行数 0；3 轮 `BEGIN`/`COMMIT` 在「单源上限 1 + 写池 3」下全部成功，证明提交归还连接与槽位）。**反向验证**：①开关判定改成恒 `true` ⇒ `tcl_rejected_when_transactions_disabled` FAILED；②去掉「TCL 只能单语句」⇒ `batch_with_tcl_is_rejected_without_opening_anything` FAILED；③`is_expired` 恒 `false` ⇒ `idle_transaction_is_rolled_back` FAILED；④跳过句柄身份判定 ⇒ `transaction_handle_is_not_portable_across_tenants` FAILED（外部租户的 COMMIT 直接成功）。四处恢复后均转绿。**CI**：PR #98 全部 success（backend-ci 6m54s / e2e-ci 7m23s / security-ci 2m46s / image-build-ci 5m8s / coverage-ci 38s / docs-ci 4.2s；frontend-ci 按 `ifModify` 跳过——本批无前端改动）。**未验证**：多副本部署（契约要求多副本保持开关 `false`）。 |
| **M11 C2 回滚守卫 + `db status`（2026-10-28，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` 全绿；`platform-storage --lib` **30**、`platform-cli` **25**（新增 4 条迁移集合运算 + 6 条 `db status` 渲染/退出码用例）。**真 PG16**：`platform-server --test schema_ahead` **1/1**（自建临时库 → 插入 version 9999 → 服务进程非零退出且日志含 `database schema is ahead of this build` 与 `[9999]`；加 `PLATFORM_ALLOW_SCHEMA_AHEAD=1` + `PLATFORM_SKIP_MIGRATE=1` 后 `/api/v1/health` 200）。CLI 实测：干净库 `pending: -` / `unexpected: -` / `embedded_latest: 10` / `applied_latest: 10` 退出 **0**，JSON `{"applied_latest":10,"embedded_latest":10,"pending":[],"unexpected":[]}`；插入 9999 后 `unexpected: 9999` / `applied_latest: 9999` 退出 **2**（JSON 同步）；错误端口退出 **1**。**反向验证**：`unexpected_applied()` 改恒返空 ⇒ `schema_ahead_refuses_to_start` FAILED（`expected unexpected == [9999], got []`），恢复后转绿。**CI**：PR #99 全部 success（`backend-ci` 3m35s / `e2e-ci` 3m2s / `frontend-ci` 1m24s / `security-ci` 1m39s / `coverage-ci` 1m39s / `docs-ci` 4.4s；`image-build-ci` 按 `ifModify` 跳过）。**未验证**：真集群。 |
| **M11 A4 入口硬化 bundle（2026-10-28，Docker rust 1.94 + nginx:alpine）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed / 0 failed**（core 31，含新增 3；admin 61，含新增 4）。**nginx**：两份配置 `nginx -t` 均 successful；起真实 nginx 实例 `curl -I` 实测四头 + CSP 逐字命中（`X-Content-Type-Options` / `X-Frame-Options` / `Referrer-Policy` / `Permissions-Policy` / `Content-Security-Policy`），且**无** `Strict-Transport-Security`。**反向验证**：① 去掉占位词分支 ⇒ `rejects_placeholder_jwt_secret` FAILED；② 把 `client_ip` 的 `!trust_proxy` 恒真 ⇒ `login_rate_limit_uses_leftmost_forwarded_ip` FAILED；两处恢复后转绿。**CI**：PR #100 全部 success（`backend-ci` 3m2s / `e2e-ci` 3m37s / `frontend-ci` 48.7s / `security-ci` 1m3s / `coverage-ci` 38.9s / `image-build-ci` 5m18s / `docs-ci` 4.2s）。**未验证**：CSP 在真实浏览器里的行为（e2e 走 Vite dev server，不经过 nginx，覆盖不到）。 |
| **M11 D2 审计可读性（2026-10-28，Docker rust 1.94 + 真 PG16 + 前端 verify）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed**。**真 PG16**：`platform-storage --test repos -- --test-threads=1` **27/27**（新增 `failed_call_records_reason`：600 个多字节字符落库为 **512 字符**且不切字、`ok` 行恒 NULL、`rejected` 保留、`datasource_id` 精确过滤后 1 行；`audit_rows_expose_username`：批量解析出 `auditor`、非 UUID 的 `user_id` 不报错且为 `null`）；`platform-admin --test audit_sink` **1/1**（失败记录经 sink 落库并回查原因）；网关 `middleware::governance` **8/8**（限速 / 守卫拒绝 / 后端错误均带上原因）。**反向验证**：① 停写 `error_reason`（恒 `None`）⇒ `failed_call_records_reason` FAILED；② 跳过 `hydrate_usernames` ⇒ `audit_rows_expose_username` FAILED（`left: None, right: Some("auditor")`）；恢复后均转绿。**前端**：`pnpm verify`（format / lint / stylelint / type-check / build）全绿（首跑 stylelint 3 处颜色写法已修）。**CI**：PR #101 全部 success（`backend-ci` 2m19s / `e2e-ci` 4m28s / `frontend-ci` 1m36s / `coverage-ci` 34.1s / `docs-ci` 5.5s；`security-ci` / `image-build-ci` 按 `ifModify` 跳过）。**未验证**：审计页在真实浏览器里的两列 / 下拉（e2e 只跑 `09-smoke` 渲染，未断言新字段）。 |
| **M12 A2 权限点拆分 + 防自提权（2026-10-28，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed**（core 矩阵用例穷举 `Permission::ALL`，已含新词表）。**真 PG16**：新增 `platform-admin --test user_role_http -- --test-threads=1` **3/3**（① 仅 `settings:manage` 的 operator 调 `GET /users` ⇒ **403**、改授 `user:manage` ⇒ 200、admin ⇒ 200；② admin `PATCH /users/c1-user/role` ⇒ **409** 且角色未变、改他人 ⇒ 404；③ 持 `role:manage` 的 operator `PUT /roles/operator/grants` ⇒ **409**，admin 改他人角色 ⇒ 200）。**反向验证**：① list handler 改回 `settings:manage` ⇒ `users_endpoints_require_user_manage_not_settings_manage` FAILED（`right: 403`）；② 去掉自改角色守卫 ⇒ `admin_cannot_change_their_own_role` FAILED（200 vs 409；夹具已备第二个 admin，排除「最后 admin」规则掩盖）；③ 去掉自改授权守卫 ⇒ `role_grants_cannot_be_self_edited` FAILED（200 vs 409）。**前端**：`pnpm verify` 全绿。**CI**：PR #102 全部 success（`backend-ci` 3m4s / `e2e-ci` 3m13s / `frontend-ci` 45.2s / `security-ci` 56.6s / `coverage-ci` 38.2s / `docs-ci` 5.2s）。**未验证**：`e2e-ci` 无编辑角色授权的 spec（服务端用例覆盖）。 |
| **M12 A1 管理员变更审计 + 回滚（v1，2026-10-28，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed**。**真 PG16**：新增 `platform-admin --test admin_changes_http -- --test-threads=1` **4/4**（① 改角色 → `GET /admin-changes?action=user.role` 出现 `before.role=viewer / after.role=operator` → 回滚后角色恢复 → 二次回滚 **409**；② 授权替换 → 记录 → 回滚恢复为空；③ operator 可读列表（`audit:read`）、回滚 **403**；④ `user.create` 回滚 **400**）。**反向验证**：① 去掉 `update_role` 的记录调用 ⇒ `role_change_is_recorded_and_rolled_back` FAILED；② 去掉回滚的 `user:manage` 判定 ⇒ `rollback_requires_the_matching_permission` FAILED（403 → 200）；恢复后 4/4 转绿。**CI**：PR #103 全部 success（`backend-ci` 2m18s / `e2e-ci` 2m27s / `frontend-ci` 49.8s / `security-ci` 1m16s / `coverage-ci` 39.1s / `docs-ci` 5.8s）。**未验证**：前端页面（v1 仅 API，见 §7 #31）；`e2e-ci` 无相关 spec。 |
| **M12 A1 v2 设置变更 + 变更审计页（2026-10-28，Docker rust 1.94 + 真 PG16 + 前端 verify）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` 全绿；`cargo test --workspace --lib` **302 passed**；`cargo test -p platform-admin --test admin_changes_http -- --test-threads=1` **5/5**（新增 `settings_change_is_recorded_and_rolled_back`：`rate_limit.global_qps` 50→60，记录 before/after，回滚恢复 50）。**反向验证**：去掉 `settings.update` 的记录调用 ⇒ 该用例 FAILED；恢复后 5/5。**前端**：新增 `/admin-changes` 页（列表 / action 筛选 / 详情 before-after / 可回滚项确认回滚 / 已回滚标记）+ 路由（admin, operator）+ 菜单 + 中英文案；`pnpm verify` 全绿（首跑 prettier 1 处、ts 1 处已修）。**CI**：PR #104 全部 success（`backend-ci` 2m2s / `e2e-ci` 2m55s / `frontend-ci` 54.8s / `coverage-ci` 33.5s / `docs-ci` 5.4s）。**未验证**：`e2e-ci` 未新增该页 spec（仅渲染兜底）。 |
| **M12 A1 v3 数据面变更记录 + 回滚（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed / 0 failed**；`platform-admin --test admin_changes_http -- --test-threads=1` **9/9**（新增 4 例：① 数据源改名 → 记录 `datasource.update` → 回滚恢复 → 二次回滚 409，并断言日志不含 `credential_enc` / `password` / 凭证变量名；② `datasource.status` enabled→disabled → 回滚回 enabled；③ 策略首次 PUT（`before.policy = null`）→ 回滚删行 → GET 回默认，再两次 PUT 后回滚恢复旧行；④ 无 `datasource:write` 的 viewer 回滚 403）。**反向验证**：① 去掉 `datasource.update` 的记录调用 ⇒ `datasource_update_is_recorded_and_rolled_back` FAILED（列表里查不到该 change）；② 去掉 `datasource.status` 回滚的 `DatasourceWrite` 判定 ⇒ `datasource_rollback_requires_datasource_write` FAILED（200 vs 403）；恢复后 9/9 转绿。前端 `pnpm verify` 全绿（`ACTIONS` 词表 +5）。**CI**：PR #105 全部 success（`backend-ci` 2m0s / `frontend-ci` 47s / `e2e-ci` 3m2s / `coverage-ci` 51.8s / `docs-ci` 9.4s；`security-ci` / `image-build-ci` 按 `ifModify` 跳过——本批未动依赖清单与镜像输入）。**未验证**：真集群。 |
| **M12 A1 v3b 身份面与外部目标变更记录 + 回滚（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed / 0 failed**；`platform-admin --test admin_changes_http -- --test-threads=1` **13/13**（新增 4 例：① 租户改名 → 记录 `tenant.update` → 回滚恢复旧名 → 二次回滚 409；② 签发 API Key → 记录 `api_key.create`（before=null，日志不含 `raw_key` / `pk_` / `hash`）→ 回滚后该 key 变为已吊销；③ 注册外部目标 → 记录 → 回滚后列表不再包含它；④ 无 `tenant:manage` 的 operator 回滚 403）。**反向验证**：① 去掉 `tenant.update` 的记录调用 ⇒ `tenant_update_is_recorded_and_rolled_back` FAILED；② 去掉该回滚的 `authorize_operator` ⇒ `identity_rollback_requires_matching_permission` FAILED（200 vs 403）；恢复后 13/13 转绿。前端 `pnpm verify` 全绿（`ACTIONS` 词表 +7）。**CI**：PR #107 全部 success（`backend-ci` 1m55s / `frontend-ci` 54.6s / `e2e-ci` 3m22s / `coverage-ci` 34.6s / `docs-ci` 6.2s；`security-ci` / `image-build-ci` 按 `ifModify` 跳过）。**首跑红 → 修复**：`tenant_api` 的 `cascade_requires_matching_confirm` / `cascade_requires_configured_archive_dir` 用 `lazy_pool` 断言「缺 confirm / 缺归档目录」必须在访问存储前返回 400/409；v3b 把 `tenants.get()` 提到两个守卫之前 → 懒池被真正使用 → 500 `pool timed out`。改为守卫之后再取快照（`1bcfe53`），干净库复跑 tenant_api 11/11 后转绿。**未验证**：真集群。 |
| **M12 A3 令牌吊销 + 降权即时生效（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed / 0 failed**；新增 `platform-admin --test token_identity_http -- --test-threads=1` **6/6**（① admin 被改为 viewer 后同一令牌 `GET /users` ⇒ 403；② 吊销后旧令牌 ⇒ 401、重登新令牌 ⇒ 200；③ 删号后旧令牌 ⇒ 401；④ 无 `ver` 的旧令牌仍 200；⑤ operator 吊销 ⇒ 403；⑥ `user.revoke_tokens` 有记录且回滚 400）。干净库回归 `tenant_api` 11 / `admin_changes_http` 13 / `api_keys_http` 8 / `user_role_http` 3 全绿。**反向验证**：① 去掉 `ver` 比较 ⇒ `revoked_token_is_rejected` FAILED；② 角色改回取 claim ⇒ `demoted_admin_loses_privileges_immediately` FAILED（恢复后 6/6）。**测试稳健性**：共享库里用户数超过默认页（20）会让「刚建的用户」掉到第二页，两处列表断言改为 `page_size=100`。**CI**：PR #109 全部 success（`backend-ci` 10m43s / `frontend-ci` 46.8s / `e2e-ci` 6m20s / `security-ci` 1m7s / `coverage-ci` 37.9s / `docs-ci` 6.7s；`image-build-ci` 按 `ifModify` 跳过）。`backend-ci` 明显偏长是因为 `Cargo.lock` 变化（platform-auth 新增 `async-trait` 依赖）导致依赖层缓存失效、全量重编。**未验证**：真集群多副本。 |
| **M12 E3 用量可见（2026-10-29，Docker rust 1.94 + 真 PG16 + 前端 verify）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **302 passed / 0 failed**；新增 `platform-admin --test usage_http -- --test-threads=1` **4/4**（基线增量断言：按天 / 工具 / 数据源聚合正确、按天升序、租户隔离、`days=0/91` ⇒ 400、缺省 7 天窗口）。前端 `pnpm verify` 全绿（Dashboard 新增「工具调用排行（本租户）」卡片，走 `/api/v1/usage`）。**反向验证**：① 去掉 `tenant_id` 过滤 ⇒ `usage_summary_is_tenant_scoped` FAILED；② 去掉 `days` 范围校验 ⇒ `usage_rejects_out_of_range_days` FAILED；恢复后 4/4。**CI**：PR #111 全部 success（`backend-ci` 3m56s / `frontend-ci` 55s / `e2e-ci` 3m52s / `security-ci` 58.7s / `coverage-ci` 37.1s / `docs-ci` 17.9s；`image-build-ci` 按 `ifModify` 跳过）。**未验证**：真集群。 |
| **M12 B4 列级脱敏（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**（新增 3 条 gateway 掩码单测：三种策略 / 大小写匹配 / dispatch 出口掩码）；`platform-admin --test column_mask_http -- --test-threads=1` **3/3**（PUT 两条 → GET 小写升序 → PUT 空数组清空；跨租户 404；未知策略与大小写重复 400）。**反向验证**：① 去掉 `dispatch` 里的 `apply_masks` ⇒ `dispatch_masks_rows_by_column_name` FAILED；② 去掉数据源租户判定 ⇒ `column_mask_api_is_tenant_scoped` FAILED。**顺带修复**：`token_identity_http` 的降权用例在干净库上会因目标是唯一 admin 被 409 挡住（`update_role` 的末位 admin 守卫），补一个 anchor admin —— 这是本批两次「干净库首跑红、复跑绿」的根因。**CI**：PR #113 全部 success（`backend-ci` 9m27s / `frontend-ci` 1m0s / `e2e-ci` 2m30s / `security-ci` 54.6s / `coverage-ci` 1m43s / `docs-ci` 9.2s；`image-build-ci` 按 `ifModify` 跳过）。**未验证**：前端页面（本批只有 API）、真集群。 |
| **B4 列脱敏前端（2026-10-29，`pnpm verify` + e2e）** | ✅ `corepack pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）；新增 e2e `19-column-masks.spec.ts`：列表行「列脱敏」→ 添加 `email`（策略 full）→ 保存 → 重开抽屉仍可见 → 删除并保存回空态。UI 只做 **API 往返**，掩码生效仍由 `usage` 之外的 gateway 单测与 `column_mask_http` 覆盖（§25.7）。**CI**：PR #119 `frontend-ci` 53.6s success、`e2e-ci` **4m48s** success（新增 spec 实跑通过）、`docs-ci` 8.9s；`backend-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `ifModify` 跳过（纯前端）。**未验证**：真集群。 |
| **M12 C1 备份与恢复（2026-10-29，Docker + 真 PG16 + postgresql-client-16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test -p platform-cli --bin platform-cli backup` **3/3**（缺 `--force` 拒绝、文件缺失拒绝、URL 密码 percent-decode 且不进 argv）。**真实演练（PG16 + client 16）**：备份产出 24.6KB dump + `MANIFEST.txt`（`sha256` 与 `sha256sum` 一致）→ 无 `--force` 退出 **2** → `--force` 恢复退出 **0**，目标库 `tenants`=2（`default` + `bk-marker`）、`_sqlx_migrations` 成功 14 条。**镜像**：`Dockerfile.allinone` / `Dockerfile.dev` 从 PGDG 装 `postgresql-client-16`（trixie 主仓只有 17，PG17 客户端恢复 PG16 会因 `transaction_timeout` 直接失败）。**CI**：PR #115 全部 success（`backend-ci` 9m15s / `image-build-ci` **6m25s（实跑含 PGDG 装 client 16 的全量镜像）** / `e2e-ci` 7m47s / `security-ci` 54.6s / `coverage-ci` 49s / `docs-ci` 4.8s；`frontend-ci` 按 `ifModify` 跳过）。**未验证**：真集群 CronJob 与恢复演练。 |
| **M12 E2 权限试算（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；新增 `platform-admin --test permission_preview_http -- --test-threads=1` **3/3**（viewer 的 operations 符合 §11 矩阵、显式 allow 出现且清空后消失、跨租户与未知用户 404）。**反向验证**：① 把试算主体换成调用者上下文 ⇒ `permission_preview_reflects_role_matrix` FAILED；② 去掉 `get_scoped` 的租户条件 ⇒ `permission_preview_is_tenant_scoped` FAILED。**边界**：本批只做只读试算，**不**放宽 P0-1 的租户硬边界（跨租户治理仍待决策）。**CI**：PR #117 全部 success（`backend-ci` 4m32s / `frontend-ci` 1m27s / `e2e-ci` 3m30s / `security-ci` 1m16s / `coverage-ci` 1m13s / `docs-ci` 16.1s；`image-build-ci` 按 `ifModify` 跳过）。**未验证**：前端入口（本批无 UI）、真集群。 |
| **M12 E1a 审计回放（2026-10-29，Docker rust 1.94 + 真 PG16 + 真 sqlite 种子）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-cli --bin platform-cli` **40 passed**（新增 replay 12 例：种子确定性 / 重播种清旧行 / 未登记别名拒跑 / 非表格工具与未知工具拒绝 / stable_order 排序哈希 / 行数+哈希差异 / 403 判 denied / audit-only 忽略列 / 退出码 SKIP>FAIL>PASS）。**活体验证（真 server + 真 sqlite）**：`replay seed` → `datasource add` → `replay run` **3/3 PASS，exit 0**；给 `demo_sqlite.email` 加 `full` 掩码后同一 fixture **2/3 FAIL，exit 1**（`orders-by-status` 不含 email 仍 PASS），清空掩码后回到 **3/3 PASS，exit 0**。**反向验证**：① 去掉别名白名单判定 ⇒ `unregistered_datasource_is_rejected` FAILED；② 去掉行数比对 ⇒ `row_count_and_hash_diffs_are_failures` FAILED；恢复后 12/12 转绿。**CI**：`backend-ci` 新增 `replay` stage（独立 PG 5433、6m 上限、复用 `$BACKEND_CACHE_IMAGE`），`ifModify` 增加 `fixtures/**`；本地以等价脚本跑通同一流程。**CI**：PR #123 全部 success（`backend-ci` 12m23s —— `Cargo.lock` 变化触发依赖缓存重建，其中 `replay` stage 实跑并输出 `PASS customers-by-id / orders-by-status / sample-customers`；`e2e-ci` 10m12s / `frontend-ci` 50.2s / `security-ci` 51.9s / `coverage-ci` 37.5s / `docs-ci` 4.7s；`image-build-ci` 按 `ifModify` 跳过）。**未验证**：真集群。 |
| **M12 E1b 审计捕获（2026-10-29，Docker rust 1.94 + 真 PG16 + 真 sqlite 种子）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-cli --bin platform-cli` **47 passed**（新增 capture 7 例：since 解析 / stable_order 推导 / 去重保留最新且升序输出 / 跳过写工具与非表格工具 / audit-only 回退 / captured 全维记录 / 白名单拒跑）。**活体验证（真 server + 真审计日志）**：连打 5 次调用（含 2 次完全相同、1 次 `list_tables`）→ `replay capture` 输出 **3 条用例**（去重生效、非表格跳过 3 条）→ 直接 `replay run` 该 fixture **3/3 PASS，exit 0**，且 hash 与手写 fixture 完全一致。**反向验证**：① 去掉白名单判定 ⇒ `capture_requires_registered_alias` FAILED；② 去掉去重 ⇒ `capture_dedupes_and_keeps_newest` FAILED；恢复后 47/47。**CI**：PR #125 全部 success（`backend-ci` 4m9s（缓存已热，其中 `replay` stage 实跑仍为 3 条 PASS）/ `e2e-ci` 4m7s / `coverage-ci` 1m37s / `docs-ci` 3.6s；`frontend-ci` / `security-ci` / `image-build-ci` 按 `ifModify` 跳过）。**未验证**：真集群。 |
| **A3/E2 前端补口（2026-10-29，`pnpm verify`）** | ✅ `corepack pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）。用户页新增两项已交付后端能力：**权限试算抽屉**（§27，展示 role / tenant / 生效 operations / 可见 tools，只读）与**吊销会话**（§23.3，二次确认 → `POST /users/{id}/tokens/revoke` → 提示 + 该用户旧令牌下一个请求 401）。新增 e2e `20-users-permissions.spec.ts`：建 viewer → 打开抽屉断言含 `datasource:read` / `tool:call` 且不含 `user:manage` → 吊销 → 该用户令牌 `/auth/userinfo` 返回 401 → `finally` 删自建用户。**首跑红 → 修复**：`getByRole('button', { name: '保存' })` 超时——antd 会在两个汉字间插空格（`保 存`），改成 `/保\s*存/`、`/确\s*定/` 后重跑。**CI**：PR #127 全部 success（`e2e-ci` **7m2s、42 passed**——含新增 spec 实跑；`frontend-ci` 1m6s / `docs-ci` 22.3s；`backend-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `ifModify` 跳过）。**未验证**：真集群。 |
| **M12 E2 切片 2 跨租户治理视图（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-admin` 全量 **128 passed / 0 failed**（13 个 test binary，`--test-threads=1` 真 PG16），新增 `--test platform_overview_http` **5/5**（跨租户计数与窗口 / 字段白名单键集 / 非默认租户 403 / `days` 边界 400 / 留痕且回滚 400）；`platform-storage` **30 + 2 + 27 + 1 全绿**（`--test repos` 27/27）。**反向验证**：① 守卫换成 `state.authorize(ctx, TenantManage)` ⇒ `overview_requires_default_tenant` FAILED（他租户 admin 拿到 500 而非 403，说明守卫确实在拦）；② 删掉 `record_change` ⇒ `overview_is_audited` FAILED（5 vs 6）；③ 响应加 `datasource_ids` ⇒ 键集用例 FAILED；④ 用量改读 `audit_logs` ⇒ `overview_counts_each_tenant` FAILED（1 vs 15）。四处恢复后 **5/5 转绿**。**未验证**：前端「平台」页（2b）、真集群。 |
| **E2 切片 2 前端（2026-10-29，`pnpm verify` + 本地真栈 e2e）** | ✅ `corepack pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）。新增一级菜单「平台概览」(`/platform`，仅 admin 可见)：按租户展示 §29 的 9 个字段、`days` 7/30/90 切换重拉、空态与错误态走 `AppListPage`；**403 渲染成权限边界提示**（`a-result status="403"`）而不是「加载失败」，因为它只对 default 租户 admin 开放。变更审计页把 `platform.tenant_overview` 标成蓝标「读操作」（与「不可回滚的写」区分）并补进动作筛选。新增 e2e `21-platform-overview.spec.ts`：菜单进入 → default 租户行可见 → 切 90 天窗口 → API 断言 `admin-changes?action=platform.tenant_overview` 有行且 `reversible=false` → 变更页显示「读操作」。**本地实跑**（真 PG16 + 真 server + vite）：21 spec **1 passed**；回归 `13-tenants` / `09-smoke` / 21 共 **6 passed / 1 flaky**（09-smoke /audit 重试后通过，与本批无关）。**CI**：PR #133 全部 success（`e2e-ci` **4m4s**——含新增 spec 实跑；`frontend-ci` 2m4s / `docs-ci` 20.4s；`backend-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `9539e09`。**未验证**：真集群。 |
| **B4 补口：列脱敏策略试算（2026-10-29，Docker rust 1.94 + 真 PG16 + 本地真栈 e2e）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-admin` 全量 **133 passed / 0 failed**（13 个 binary，真 PG16），`column_mask_http` **8/8**（新增 5 例：已保存策略 / 显式未保存策略 + `null` 真 null / 无掩码列 400 + 未知策略 400 / 跨租户 404 / 257 字符 400 + 256 通过）。**反向验证**：① 把 `mask_value` 换成原值直出 ⇒ `preview_uses_saved_strategy` FAILED（`masked:"alice@example.com"` vs `"al*************om"`）；② 去掉 `owned_source` ⇒ `preview_is_tenant_scoped` FAILED（200 vs 404）。前端 `pnpm verify` 全绿；e2e `19-column-masks`（含新增试算步骤）**1 passed**。**首跑红**：i18n 文案里的 `alice@example.com` 触发 vue-i18n linked-message 编译错，整页白屏 —— 改 `alice{'@'}example.com` 后转绿。**CI**：PR #135 全部 success（`backend-ci` 4m12s / `frontend-ci` 43.9s / `e2e-ci` 3m22s / `coverage-ci` 53.9s / `docs-ci` 10.2s；`security-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `45d6a45`。**未验证**：真集群。 |
| **E2 30a 支持访问后端（2026-10-29，Docker rust 1.94 + 真 PG16）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-admin` 全量 **140 passed / 0 failed**（14 个 binary，真 PG16），新增 `support_access_http` **7/7**（窗口只换租户不换人 / 写与非 GET 一律 403 且文案为 read-only / 过期与吊销即时失效 / 会话绑定本人 / 理由与 TTL 边界 400 / 平台视图不可链式访问 / 开与关各留一行审计）；`platform-storage` **30 + 2 + 27 + 1 全绿**。**反向验证**：① 去掉中间件的 `ctx` 覆写 ⇒ `support_session_scopes_reads` FAILED（读到的是本租户空列表）；② 去掉非 GET 拦截 ⇒ `support_session_blocks_writes` FAILED（工具调用直达 handler，返回 `404 tool not found` 而非 403 read-only —— 这正是数据面风险）；③ 去掉 `expires_at/revoked_at` 判定 ⇒ 过期会话仍 200；④ 去掉理由长度校验 ⇒ 空理由也能开窗。四处恢复后 7/7 转绿。**CI**：PR #138 全部 success（`backend-ci` 3m35s / `e2e-ci` 4m32s / `coverage-ci` 35.7s / `docs-ci` 12.3s；`frontend-ci` / `security-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `74426ec`。**未验证**：前端入口与横幅（30b）、真集群。 |
| **E2 30b 支持访问前端（2026-10-29，`pnpm verify` + 本地真栈 e2e）** | ✅ `corepack pnpm --dir frontend verify` 全绿（format/lint/stylelint/type-check/build）。平台概览每行新增「支持访问」→ 弹窗（时长 15/30/60 + 理由必填 ≥ 8 字符）→ 开窗；顶部 `SupportBanner` 显示目标租户、倒计时与「结束」，到期自动消失。`api/request.ts` 统一挂 `X-Support-Session`，**排除 `/auth/*` 与 `/platform/*`**（否则会把「我是谁」和「开窗/关窗」也换成目标租户）；会话存 `sessionStorage`，刷新后以 `GET /platform/support-sessions` 校正（本地有、服务端无 ⇒ 清掉）。**e2e**（真 PG16 + 真 server + vite）：`22-support-access` 覆盖 开窗 → 横幅 → 带会话读目标租户（`total=0`）→ 写请求 403 → 结束 → 横幅消失，**1 passed**；同批回归 `21-platform-overview` / `09-smoke` / `13-tenants` / `15-api-keys` 共 **9 passed / 0 failed**。**首跑红 → 修复**：`frontend-ci` 的 `prettier --check` 命中 `e2e/22-support-access.spec.ts`（该用例是在本地 `verify` 之后才写的，只跑了 playwright）——`prettier --write` 后重跑全绿。**CI**：PR #140 全部 success（`frontend-ci` 1m8s / `e2e-ci` 3m9s / `docs-ci` 6.2s；`backend-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `dcca3b4`。**未验证**：真集群。 |
| **M11 C3 自检端点 + 探针分离（2026-10-29，Docker rust 1.94 + 真 PG16 + 真二进制）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **305 passed / 0 failed**；`platform-server` 全部 **6 passed**，其中新增 `--test system_check` **1/1**（可写归档目录 ⇒ 200、五项 `ok`、name 顺序为 database/schema/master_key/archive_dir/pools、响应不含库名与 `SELECT`；归档目录不可写 ⇒ **503** + `status=degraded` 且**只有** `archive_dir` 失败，证明是逐项判定）；`schema_ahead` 1/1 不回归。**反向验证**：把 `degraded` 恒置 `false` ⇒ `system_check_reports_ok_and_degraded` FAILED（期望 503、实得 200，且响应里 `archive_dir.ok=false` 而 `status=ok`）。**部署**：`deploy/k8s/deployment.yaml` 与 `deploy/helm/.../deployment.yaml` 的 readiness 改指 `/api/v1/system/check`，liveness 仍 `/api/v1/health`；`SMOKE-TEST.md` 增「自检 / 依赖降级」两行。**CI**：PR #142 全部 success（`backend-ci` 5m57s / `e2e-ci` 6m43s / `security-ci` 1m5s / `coverage-ci` 47.6s / `docs-ci` 5s；`frontend-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `220ba60`。**未验证**：真集群。 |
| **M11 B3 MySQL 语句超时兜底修正（2026-10-29，Docker rust 1.94 + 真 MySQL 容器）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **306 passed / 0 failed**（新增 `mysql_wrappable_classifies_statements`），`platform-datasource --lib` 31/31。**真 MySQL 容器**（`--test statement_timeout_containers -- --ignored`，testcontainers + 本机 docker.sock）**1/1**（一个用例内两件事：`statement_timeout_secs=1` + `SELECT SLEEP(5)` ⇒ 返回错误且耗时 **< 4s**；`SHOW TABLES` 仍走原样路径成功。合并原因：CI 把 MySQL 固定到白名单端口，同二进制两个容器会抢同一端口——见 #150 首跑红）。**反向验证**：把兜底改回「任何错误都重跑」⇒ 慢查询用例 FAILED（5 秒查询**直接成功**、`outcome.is_err()` 为假——超时被静默取消，正是清单里那条待复核的缺陷）。**未验证**：CNB `container-tests` 实跑（本地用等价参数）；SQLite 仍无语句级超时（§32.3 已明示为非目标）。**CI**：PR #144 全部 success（`backend-ci` 3m36s——含 `container-tests` 实跑新用例；`e2e-ci` 10m41s / `coverage-ci` 9m53s / `docs-ci` 4.6s；`frontend-ci` / `security-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `1c01916`。 |
| **M11 D1 仪表盘统计后端口（2026-10-29，Docker rust 1.94 + 真 PG16 + 本地真栈 e2e）** | ✅ `cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **306 passed / 0 failed**；`platform-admin` 全量 **143 passed / 0 failed**（真 PG16），新增 `--test dashboard_http` **3/3**（`by_day` 补齐缺失日且窗口外与 `duration_ms = NULL` 不计、`avg` 只按有样本行加权、租户隔离、`days` 0/91 ⇒ 400）；前端 `pnpm verify` 全绿，仪表盘改接 `/dashboard/summary`，删除客户端 `buildTrend` 与 500 行切片；本地真栈 e2e（真 PG16 + 真 server + vite）`09-smoke` + `21-platform-overview` **4 passed**。**反向验证**：去掉 `audit_logs` 的 `tenant_id` 过滤 ⇒ `dashboard_summary_is_tenant_scoped` FAILED（`total_calls` 101 vs 1）。**顺带实测**：`GET /api/v1/system/check` 在真栈返回五项全 ok（C3 的线下复现）。**CI**：PR #146 全部 success（`backend-ci` 4m46s / `e2e-ci` 3m25s / `frontend-ci` 1m19s / `coverage-ci` 1m42s / `docs-ci` 6.1s；`security-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `1e94e73`。**未验证**：大流量下的聚合耗时、真集群。 |
| **F1 收尾：协议口径与客户端片段（2026-10-29，`pnpm verify` + 本地真栈 e2e）** | ✅ `corepack pnpm --dir frontend verify` 全绿。`mcpDebug.protoNotice` 按 §6.1 重写：去掉「草稿协议」「Claude / Cursor 用 2025-06-18 会被拒连」的过时口径，补齐 **`server/discover` 握手 + `Mcp-Method` 头 + `params._meta` 的 `protocolVersion` / `clientCapabilities` 两个键**与「带协商开关可探测 2026-07-28」提示。stdio 片段不再给出不存在的入口（改为「需自行嵌入 `platform_gateway::serve_stdio`；发行版未提供 stdio 入口」，`env` 由 `PLATFORM_JWT_SECRET` 改为 `PLATFORM_TOKEN`）。e2e `12-debug` 增加 5 条断言（`server/discover` / `_meta` / `clientCapabilities` / **不含「草稿」** / stdio 片段含 `serve_stdio`）。**本地真栈**（真 PG16 + 真 server + vite）：`12-debug` **1 passed**。**CI**：PR #148 全部 success（`e2e-ci` 3m5s / `frontend-ci` 2m1s / `docs-ci` 6.7s；`backend-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `6a1bf0e`。**未验证**：真集群。 |
| **发布链路修复：tag_push 首次发布（2026-10-29，ISSUE #152 诊断）** | 🟡 **静态验证通过、流水线未实跑**（沙箱无 Docker）。`v0.1.0` 首次 tag 发布：amd64 构建**成功并已推送**（`#37 DONE 37.6s`），随后 `trivy image` 红在 `UNAUTHORIZED: unauthorized to access package scduan/dataaigateway/app, action: pull`——凭据根本没送到 registry，与 token 权限无关（`tag_push` 属可信事件、token 带 `registry-package:rw`；`docker login` 用同一 token 也是 `Login Succeeded`）。根因：trivy 读 `DOCKER_CONFIG` 判定的 docker 配置，`credsStore` 指向容器内不存在的 credential helper，解析失败后**静默丢弃** `auths`，退化成匿名拉取。修复：① trivy stage（扫描 + SBOM）改用干净的 `DOCKER_CONFIG` + `{"credsStore":"none"}` 并先 `docker login` 写入同一份 config，删掉 `TRIVY_USERNAME/PASSWORD`（`TRIVY_PASSWORD` 还要过 CSV 解析，20 字符以上的 JWT 本来就不可靠）；② buildx `--cache-to` 由 `mode=max` 降为 `mode=min,image-manifest=true,oci-mediatypes=true`（按 `docs.cnb.cool/zh/artifact/docker.md` 的缓存导出限制；缓存只是加速手段，不值得拖红发布）；③ 曾新增 `auto_tag` → `sync-version` 收口版本号漂移——**2026-11-01 已移除**（独立事件不触发，见 §5.3 注）。**本地已验**：两处 shell 片段在临时 git 仓库实跑（版本对齐 11 文件 / 19 行、幂等复跑输出「无需提交」、非 semver 跳过；trivy 片段用假 docker/trivy 断言 config 与参数）；`.cnb.yml` 与两份 compose 均过 YAML 解析，`tag_push` 仍是 3 个作业。**未验证**：CNB 实跑、推送到受保护 `main` 是否被拒（`auto_tag` 触发链一项已随作业移除关闭） |

---

## 7. 已知限制与未完成

1. **MCP 协议版本（已支持多版本，2026-11-04 收口）**：`3001` 由官方 `rmcp` 3.8 提供，自动协商 `2024-11-05 / 2025-03-26 / 2025-06-18 / 2025-11-25 / 2026-07-28`；`rust-mcp-sdk` / `rust-mcp-axum` 已整体移除，服务端与联邦客户端均走 `rmcp`（#67–#79）。本仓实测覆盖 `2025-06-18`（有状态会话）与 `2026-07-28`（无状态，`server/discover` + `Mcp-Method` + `_meta`，网关自动补 `MCP-Protocol-Version` 头）；其余三版为 rmcp `KNOWN_VERSIONS` 口径、未单独跑用例。`2025-06-18` 会话按建立时凭据钉租户。详见 §7 #67–#79 与 `docs/interfaces.md §6.1`。**原「只支持 `2026-07-28` / 决策维持 A / rmcp 仅触发式后备」的旧口径作废**（那是迁移前 `rust-mcp-sdk` 2.0 的限制）。
2. ~~**外部 MCP 目标无前端页面**~~：✅ 已完成（2026-10-15）。`/mcp-external` 页面已上线，支持列表/新增/删除。
3. ~~**inline 明文凭证**~~：✅ 已完成（2026-10-15）。`PLATFORM_ALLOW_INLINE_CREDENTIALS` 环境变量控制开关（默认关闭）；DTO 层 `validate_credential_ref(allow_inline)` 参数化；`CompositeResolver` 用配置构建；CLI 同步支持。
4. **前端 lint 已补齐工具链**：`pnpm lint` 执行 ESLint（`eslint . --max-warnings 0`），另有 `stylelint` / `prettier --check` / `vue-tsc --noEmit`，`pnpm verify` 一次跑全。（原文「未引入 ESLint」已过时——PR #12 已引入。）
   用户管理**后端 API（t11，2026-10-15）与前端 `/users` 页（t5）均已实现**：`platform-admin` 新增 `handlers/users.rs` 与 4 条 `/api/v1/users*` 路由；存储层 `UserRepo` 增加改角色 / 删除（事务化，含防自删与防最后一个 admin 降级/删除）。规格见 `interfaces.md §5.3`；权限矩阵编辑页 `/roles` 已存在（见 §11）。
5. **PG/MySQL 容器集成测试**（testcontainers）默认 `#[ignore]`，需 Docker 环境；本批 **C3/t10 已在 Docker 环境跑通**（含 Docker-in-Docker / `DOCKER_HOST=tcp://…`，经 `tests/support::host_of` 解析）。`testcontainers` 0.27.3 **不支持** `TESTCONTAINERS_HOST_OVERRIDE`，改用自定义 `PLATFORM_TESTCONTAINERS_HOST`（`tests/support/mod.rs::host_override`；CI `container-tests` 已注入 `127.0.0.1`）。仍**不**随默认 `cargo test` 运行，需显式 `-- --ignored`；**CI 已接入（M4-C4，2026-10-15）**：PR `backend-ci` 的 `container-tests` stage（见 §5.3）。**首跑 PR #17 暴露端口白名单问题（`PoolTimedOut`），已修复**：容器固定映射到互不相同的白名单端口 5432/8080/3001、Vault 改容器内 healthcheck；**PR #18 首跑转绿**。
6. **审计日志保留/归档（B3，2026-10-15）：存储层 + 配置 + 服务端装配均已落盘**。已实现：配置 `audit.{enabled, retention_days, cleanup_interval_secs, archive_dir}`（`config/default.yaml` + `platform-core::AuditConfig`，默认 `true / 0 / 3600 / ""` ⇒ **缺省行为与旧版一致、永久保留**）；`platform-storage` 新增 `retention.rs`（`retention_cutoff` / `purge_once` / `run_retention_loop`）与 `archive.rs`（删除前导出 CSV，列序见 `interfaces.md §17.2`），`AuditRepo::{fetch_older_than, delete_ids}`（批量 1000、先归档后删除、写盘失败则该批不删）；契约见 `interfaces.md §17`。**运行时装配（t18，2026-10-15）**：`platform-server/src/main.rs:110` 启动时 `tokio::spawn(run_retention_loop(hot.clone(), storage.audit()))`；循环每 tick 读取热配置并自门控（`audit.enabled && retention_days > 0 && cleanup_interval_secs > 0`），缺省 `retention_days = 0` ⇒ 空转、永久保留（与旧版一致）。本批已 `cargo fmt/clippy/test` 验证通过。**CLI `audit purge`（`--older-than-days N [--archive-dir DIR] [--dry-run]`，`0` 拒参）与指标 `platform_audit_purged_total` 已实现（2026-10-15）**，契约见 `interfaces.md §17.5`。遗留：**多租户管理 UI（B4）已实现（2026-10-15）**——后端 `/api/v1/tenants*`（`interfaces.md §5.4`，仅 `default` 租户 admin）+ 前端 `/tenants` 页。
   **BE3（2026-10-17）在此之上加「按租户覆盖 + 按租户清理」**：settings 前缀 key `audit.retention_days.<tenant_id>`（`is_managed_key` 接受「前缀 + 合法 tenant id 词法」，**`MANAGED_KEYS` 仍为 4 个全局键**，覆盖键由 `SettingsRepo::tenants_with_retention_override()` 前缀查询发现）；`retention.rs` 新增 `purge_tenant_once` / `count_expired_for_tenant` / `with_retention_days` / `parse_retention_days`，每 tick **先逐个覆盖租户按各自窗口清理、再跑一次全局批**，全局批的 `fetch_older_than` 内部排除有覆盖的租户（`tenant_id NOT IN (...)`），保证「全局短窗口」不会误删被覆盖租户的更长保留数据；顺序固定、两趟互补、任一趟失败仅 `warn!`（best-effort 不变）。指标 `platform_audit_purged_total` 增加 `tenant` label（全局批用 `__global__`，与限流桶同名约定）；CLI `audit purge` 增 `--tenant <id>`（缺省跑全局批）。**并行用例互删问题随之消除**（不同租户清理不再重叠，无需加锁），`platform-storage/tests/repos.rs` `+199` 行覆盖。**本批未新增迁移**（仍为 001–008）。
7. **前端 e2e 已恢复（本地可跑）**（2026-10-15，C4）：Playwright 套件仍在 `frontend/e2e/`（13 个 spec + 配置；M7 后 14 个）；`frontend/package.json` 已补回 `e2e` / `e2e:ui` / `e2e:install` 三个脚本。运行前需 `playwright install chromium`，并以 `E2E_BASE_URL` 指向已跑起的服务。本批仅恢复为**本地可跑**；**CI 门禁已接入（M4-C4，2026-10-15）**：PR 作业 `e2e-ci`（见 §5.3）；**PR #17 上首跑通过（4m53s）**。

8. **删除数据源已级联清理**（2026-10-14 修复）：`DataSourceRepo::delete_cascade` 在**同一事务**内完成「删源 + 清该源的 `tool_policies` + 清 `role_grants` 中 `kind='datasource'` 的行」；删除无匹配时回滚并返回 false。`kind='tool'`（跨源）与 `'operation'` 的授权**保留**。两张表仍**不设外键**（外键会挡住删源）。真实 PG 回归见 `platform-storage/tests/repos.rs`。
   `daily_quota`（每日配额，B2，2026-10-15）**已实现**：迁移 `008_daily_quota.sql` + `tool_usage_daily` 按 UTC 日计数、跨天自然重置（无需定时任务）；判定在 `ToolGovernor`，见 `interfaces.md §10.2`。
9. **SQL 预检端点的 404/403 回归已补齐（C1，2026-10-15）**：新增 `platform-admin/tests/sql_precheck_http.rs` + `tests/support/`（HTTP 级脚手架，驱动真实 router，消除原「platform-admin 无 HTTP 测试脚手架」缺口）。**403**（调用者无 `tool:call`）在授权层即拒，无需 DB，`cargo test` 直接覆盖；**404**（数据源不存在 / 不属调用者租户）走真实 `DataSourceRepo::get`，需显式 `TEST_DATABASE_URL`（**无 `DATABASE_URL` 回退**），未设置时**跳过而非失败**（同 `tests/audit_sink.rs`）。`precheck_verdict` 的 4 个纯函数用例（allowed / DROP 拒 / 空串拒 / wire 形状）仍保留。**遗留**：404 用例依赖 DB 环境变量，默认 `cargo test` 不覆盖它。
10. **PG/MySQL 自省已补容器化回归（C2/C3，2026-10-15）**：新增 `platform-datasource/tests/describe_table_containers.rs`，对**真实 PG 与 MySQL 容器**断言 `describe_table` 的 `comment`/`foreign_keys`/`estimated_rows`；Docker 必需、默认 `#[ignore]`，运行：`cargo test -p platform-datasource --test describe_table_containers -- --ignored`。SQLite 仍有单测覆盖。原「PG 仅手工验证、MySQL 仅经编译与 SQL 审阅、三方言均无容器化回归」的说法作废。**遗留**：默认 `cargo test` 不执行（需 `--ignored`）；**CI 已接入（见 §5.3），随 `container-tests` 在 PR #17 首跑——该 stage 因端口白名单报 `PoolTimedOut`，已修复，PR #18 首跑转绿**。

11. **M8 主批 + M9 第一/二波已交付（2026-10-27，`ae20950`）；后续待办**：
    - **M8 主批**：BE4 级联删除（§5.4.1，PR #47）、BE5 30s 池自愈（§9.5.1，PR #48）、FE5 i18n（§16.3，PR #49）、CI5a k8s 最小清单 + 告警 + compose（PR #50）。
    - **M9 第一波**：DB 门禁 `db-tests`（PR #52）、租户级联 UI（PR #53）、CI5b-1a 非 root（PR #54）。
    - **M9 第二波**：
      - **FE1 服务端排序**：契约 §2.1，users/tenants/datasources/audit 四端点 + 四页面；稳定 id tie-breaker；PR #59。
      - **CI5b-2 k8s 生产化**：NetworkPolicy（ingress-nginx→8080、monitoring→15020）、审计 PVC、Ingress（SSE 超时注解）、只读根 + fsGroup/seccomp；PR #57。**HPA/Helm 暂缓**（启动即迁移，多副本会并发迁移）。
      - **promtool + 池重建告警**：security-ci 校验 Prometheus 配置；`DatasourcePoolReloadFailing`；PR #58。
    - **BE5 真实 `reencrypt` 端到端**（服务 + CLI + 真实目标库）：**已交付**（2026-10-27）。新增 `platform-server/tests/reencrypt_reconcile.rs`：真 PG（元数据库 + 被治理目标库）+ 真 `platform-server`（新钥 v2）+ 真 `platform-cli credential reencrypt`，从 CLI 退出计时**实测 29.94s 自愈**（契约 ≤30s），并经管理 API `POST /api/v1/mcp/tools/{id}_list_tables/call` 真实查到目标表 `seeded_be5`。**实测发现并修复一个真 bug**：`CredentialCipher::from_env` 恒取 `DEFAULT_KEY_VERSION=1`，轮换到 v2 后运行实例永远按 v1 校验 → 自愈永不生效（服务日志 `credential not found: credential key version 2 is not available (have 1)`）；修复 = 新增可选 `PLATFORM_MASTER_KEY_VERSION`（缺省 1）声明进程持有的密钥代次，见 `interfaces.md §9.1`。同测试还覆盖反向用例（轮换前该源 `outcome=failed`、工具调用 404），避免恒真。
    - **后续待办**：
      - ~~**SBOM + 安全门禁收紧**~~：✅ 已交付（2026-10-27）。SBOM 随 tag 发布产出（双架构 CycloneDX + 附件留档）；`cargo audit` / `trivy fs` / `trivy image` 全部转为阻断，存量项登记在 `backend/.cargo/audit.toml` 与 `.trivyignore.yaml`（带 `expired_at`）；顺带精确升级 6 个依赖。
      - ~~**Helm/HPA**~~：✅ 已交付（2026-10-27，CI5b-3）。启动迁移拆成 `platform-cli db migrate` + Helm `pre-install/pre-upgrade` Job（`app-migrate`），应用侧新增 `PLATFORM_SKIP_MIGRATE=1`（跳过迁移但仍校验 schema，落后即启动失败）；新增 `deploy/helm/dataaigateway` chart（Deployment/Service/ConfigMap/Secret/PVC/Ingress/NetworkPolicy/迁移 Job/HPA），HPA 与 RWO 卷的冲突用模板 `fail` 守卫挡住；CI 增加 `helm lint/template` 校验（3 种形态 + 1 个反向用例）。
      - ~~**CI 触发优化**~~：✅ 已完成（2026-10-27）。`image-build-ci` 的 `ifModify` 由 `deploy/**` + `**/Dockerfile*` + `docker-compose*.yml` 收窄为 `deploy/Dockerfile.allinone` / `deploy/entrypoint.sh` / `deploy/nginx.allinone.conf` / `config/**` / `.dockerignore`；k8s、prometheus、`deploy/ci/**`、`Dockerfile.dev` 改动不再白跑 ~5min 镜像构建，且补上原先漏掉的 `config/**`（Dockerfile 会 `COPY config/`）。
      - **真集群冒烟（唯一待办，2026-11-04 暂缓）**：`kubectl --dry-run=server` / Pod Ready / NetworkPolicy 对探针影响 / HPA 实际扩缩。**静态可做的部分已补（2026-10-27）**：`security-ci` 用 kubeconform `-strict` 按 k8s 1.31 schema 校验手写清单 + chart 三种渲染形态（未知字段/类型错误在合并前拦下），并带两个反向用例证明门禁非恒真；剩下的是**运行时**行为，本沙箱无集群——**2026-11-04 决定暂缓执行**（环境无 `kubectl` / `helm` / kubeconform 与可用集群），见 §7 #64；拿到集群后按 runbook 执行并回填结果。**执行前提与步骤已写成 runbook：`deploy/k8s/SMOKE-TEST.md`**（集群版本 / StorageClass / metrics-server / RWX / 镜像需含 `platform-cli` / Secret 三个必需 key / CNI 探针白名单，逐项带确认命令，附判定标准、已知坑与结果记录表）。
    - **下一阶段：`docs/dev-plan-v4.md`（2026-10-27 立项）**：五视角（后端/MCP、前端、安全、运维、产品）只读分析 + 逐条复核后的结论。**P0 三条必须先修**（跨租户数据面未隔离 / Agent 无独立身份 / 外部 MCP 联邦未接线），之后才是治理纵深与可售性；每条都标了「已验证 / 待复核」与验收方式。
    - **M7 结论保留**：FE4 入口 1315.92 → 38.78 kB（`antd` 988.78 / `echarts` 507.05 kB 仍 >500 kB）；CI3/CI4 已交付，`coverage-ci` 已在 PR #47/#48 首次实跑通过；`14-tenant-login.spec.ts` 8 例已并入。
12. **M10 第一波已交付（2026-10-28）：三条 P0 中的前两条（地基）**。
    - **P0-1 租户硬边界**（`20b9071`，PR #70）：`DataSourceHandle`/`DataSourceSpec` 携带 `tenant_id`，`fingerprint` 纳入租户，空租户在 `validate()` 拒绝；`tools/list|call`、`resources/*`、`prompts/get`、`/api/v1/mcp/*` 镜像统一**先判租户归属再走 §11 授权**，跨租户一律 404（admin 亦然）。**验证**：`cargo fmt/clippy -D warnings/check --workspace --all-targets` 通过；新增 2 条双租户隔离用例；**反向验证**——把 `ids_for_tenant`/`get_for_tenant` 改回 `ids()`/`get()` 后两例立即 FAILED，恢复后转绿。CI：backend 2m6s、e2e 2m42s、coverage 1m1s 全绿。
    - **P0-2 Agent 独立身份（API Key）**：后端 `e2b0649`（PR #71）+ 前端 `13b26bf`（PR #73）。
      - 管理端点 `GET/POST /api/v1/api-keys`、`DELETE /api/v1/api-keys/{id}`（`settings:manage`，按租户隔离；201/204）；角色上限（不得高于签发者，403）、`datasource_ids` 必须属本租户（400）、明文仅创建时返回一次。
      - MCP 端口改用 `CompositeSdkAuthProvider`：`pk_` 前缀走 API Key，其余走 JWT；**每请求查库**，吊销即时生效；`AuthInfo.user_id` 留空。
      - CLI `api-key issue/revoke/list`；前端 `/api-keys` 页（一次性明文弹窗 + 吊销确认 + i18n）。
      - **验证**：本地 `cargo fmt/clippy`、`cargo test -p platform-gateway --lib`（95）、`platform-admin --lib`（50）、`platform-storage`（24）；**反向验证**——把 `ensure_role_ceiling` 改成恒 `Ok(())` 后「operator 签发 admin key」用例 FAILED，恢复后通过。前端 `pnpm verify` 全绿（首跑 Prettier 2 处格式问题 → `pnpm format` → 复跑绿）。CI：backend 2m55s、e2e 2m10s、frontend 45.9s 全绿。
    - **契约**：`interfaces.md §18`（PR #69，2026-10-28 冻结）。**本期不做 `expires_at`**（表无过期列，需迁移 + 索引 + 清理任务，已写入 §18.2 说明）。
    - **遗留（下一波）**：
      - ~~**P0-3 外部 MCP 联邦接线**（v4 §2.3）~~：✅ **已交付**（2026-10-28，见 §7 #14）。
      - ~~租户硬边界只有**双租户 SQLite** 用例~~：判定发生在 `DataSourceRegistry` 的过滤层（`ids_for_tenant` / `get_for_tenant`），**不触 SQL**、与方言无关；双租户 SQLite 用例（`another_tenants_datasource_is_invisible_and_absent`）与联邦跨租户用例（`tenants_do_not_see_each_others_federated_tools` / `cross_tenant_call_is_not_found_not_forbidden`）覆盖的是同一判定。真 PG 版本属可选加保险，不再列为欠账。
      - ~~API Key 的 HTTP 级 201/403/400/404 全链路用例待补；`/api-keys` 无 e2e spec~~：✅ 已交付——`platform-admin --test api_keys_http` **8 例**（一次性明文只回显一次且只存哈希 / 无 `settings:manage` ⇒ 403 / 签发角色不得高于自身 / 非法 body ⇒ 400 / 同租户重名允许 / 跨租户 `datasource_ids` ⇒ 400 / 跨租户吊销 ⇒ 404 且密钥存活 / 吊销 ⇒ 204 并翻为 disabled）；e2e `15-api-keys.spec.ts`（列表 → 新建一次性明文 → 吊销 → 标记已吊销）。
13. **Agent 开工门禁（2026-10-28，`chore/agent-conventions`）**：把「开工前读规范」从口头要求变成随仓库分发的机制（新会话 / 子 agent / worktree 都覆盖）。
    - **`CODEBUDDY.md`（仓库根，57 行）**：§1 开工自检（读 `team-collaboration.md` §2/§3/§9/§10 + `interfaces.md` §14.1 + `progress.md` §7，回报「已读 + 3 条硬约束 + 文件范围」后才允许 `Write`/`Edit`）、§2 硬约束、§3 验证矩阵、§4 常用命令、§5 门禁说明。会话启动自动注入。
    - **`.codebuddy/settings.json` + `.codebuddy/hooks/**`**：`SessionStart` 注入清单；`UserPromptSubmit` 同一会话每 30 分钟最多一次提醒；`PreToolUse(Bash)` 阻断「main 上 commit / 推 main（含 refspec、HEAD:refs/heads/main）/ 强推 / `--no-verify` / 缺「验证」小节的 PR」；逃生开关 `CODEBUDDY_SKIP_GUARD=1`（需在 PR 写明原因）。
    - **`docs/team-collaboration.md`**：新增 §12（派单模板 + PR 描述模板）、§13（门禁分层与边界），版本 v1.2。
    - **验证**：`bash .codebuddy/hooks/selftest.sh` = **16 passed / 0 failed**（正反两面：main 上 commit 被拦、特性分支 commit 放行、refspec 推 main 被拦、强推/force-with-lease 被拦、`git -C` 形式同样生效、PR 带/不带「验证」小节分别放行/拦截、逃生开关放行）；`python3 -m json.tool .codebuddy/settings.json` 通过。
    - **反向验证**：把 `current_branch` 改回只用 `rev-parse --abbrev-ref HEAD` 时，「main 上提交被拦」用例立即 FAIL（unborn 分支返回 `HEAD`），修复为 `symbolic-ref` 优先后转绿。
    - **`.gitignore`**：由「整个 `.codebuddy/` 忽略」改为只放行 `settings.json` / `hooks/` / `rules/` / `CODEBUDDY.md`；`settings.local.json`、`skills/`、`agents/` 仍忽略。

14. **M10 P0-3 外部 MCP 联邦接线已交付（2026-10-28）**：契约先冻结（`interfaces.md §18.3`，12 个冻结点：命名/唯一性/租户隔离/刷新/降级/`auth_ref`/预算/错误码/装配边界/兼容性/DoD），再接线。
    - **装配**：`platform-server/src/main.rs` 在数据源 backend 之后 `add_backend(federation)`，启动 refresh（失败仅 `warn!`）+ 30s 对账；`governor`/`grants` 沿用 router 上的同一份，联邦未另装（避免 QPS/配额双计）。
    - **实现**（`platform-gateway/src/federation.rs`）：快照整体替换（无 `clear()` 空窗）、租户判定在建连之前（跨租户 404 而非 403，admin 亦不跨租户）、`auth_ref` 经 `CredentialResolver` 解析后以 `Bearer` 出站（`encrypted` 拒收、`inline` 受 `PLATFORM_ALLOW_INLINE_CREDENTIALS` 控制）、连接 5s / 请求 `mcp.query_timeout_secs` / 结果超 `mcp.max_result_bytes` 报错不截断、失败丢会话不重试、`platform_federation_refresh_total{outcome}` 六值。
    - **迁移** `009_external_target_name_unique.sql`：`UNIQUE (name)` 全平台唯一；**存量重名时迁移主动失败并保留数据**（不自动改名/删除）——升级前须先人工消歧。
    - **管理面**：`POST/DELETE /api/v1/mcp/external` 写成功后同步刷新；`name` 正则 `^[a-z0-9][a-z0-9_-]{0,63}$`、`stdio`→400、与 `datasources.id` 或他租户目标重名→409；`GET`/`POST` 响应中 `inline` 的 `value` 替换为 `***`。
    - **验证**：见 §6「M10 P0-3 联邦接线代码级验证」行（fmt/clippy/check/workspace test/真 PG16/前端 verify 全绿 + 两条反向用例）。
    - **本批未收口（下一波）**：
      - ~~策略端点只做了一半~~：✅ 已收口（2026-10-28，见 §7 #16）。`resolve_qualified` 现按「本租户数据源 id ∪ 本租户外部目标 name」解析，联邦工具 `<target>_<tool>` 可读可写策略；数据源目标仍只接受 `BASE_TOOLS`。
      - 原生替换的「无空窗」只有结构性保证（单次 swap），未写成可断言用例（微秒级采样会 flaky）。
      - ~~`/mcp-external` 页仅删了 `stdio` 选项，表单类型仍是 `'http' | 'stdio'`；无该页 e2e~~：✅ 已收口（2026-10-28，PR #83）——类型锁死 `'http'`，新增 `e2e/16-mcp-external.spec.ts`（含 stdio→400 反向用例）。

15. **（既有，非本批引入）`platform-storage/tests/repos.rs` 两个 retention 用例在默认并行下不稳定**：`retention_global_pass_excludes_overridden_tenants`（`:1029` 断言全局 `deleted==1`）与 `count_expired_for_tenant_previews_one_tenant`（`:1090` 断言全局 `==3`）用**全表计数**，而 `lock_audit_table()` 只是**进程内** `tokio::Mutex`，其它并行用例插入的过期审计行会被计入。
    - **证据（2026-10-28）**：`main@42e3c5c` 在**全新库**上连跑两次分别 23/24、22/24 失败；同一份二进制换 `--test-threads=1` 则 24/24 通过；单独跑该用例通过。P0-3 分支同样现象（**非本批回归**）。
    - **建议修法**：两例改为「按本用例插入的 tenant/id 计数」，或让所有会插入过期行的用例统一持锁；修好前 `db-tests` 对 repos 建议加 `--test-threads=1`。
    - **已修复（2026-11-09）**：`retention_global_pass_excludes_overridden_tenants` 的全局 `deleted==1` 改为 `>=1`，`count_expired_for_tenant_previews_one_tenant` 的全局 `==3` 改为 `>=3`；两例的 per-tenant 精确断言（plain 被清理 / overridden 保留 / scoped 2 / bystander 1）保持不变。真 PG16 以 `--test-threads=8` 连跑 3 次通过（`db-tests` 仍保留 `--test-threads=1`，属额外保险，不影响结论）。

16. **M10 P0-3 策略端点收口（2026-10-28）**：`GET/PUT /api/v1/mcp/tools/{name}/policy` 此前只认数据源 id 且只允许 `BASE_TOOLS`，联邦工具一律 400；执行侧 `McpRouter::dispatch`→`ToolGovernor` 早已按 `(target 名, 裸远端工具)` 存取 `tool_policies`，两端不一致。现 `resolve_qualified` 以「本租户数据源 id ∪ 本租户外部目标 name」做最长前缀解析：
    - 数据源目标仍只接受 6 个 `BASE_TOOLS`（未知工具 400 不变；名称冲突时按数据源校验，与 `dispatch` 的路由顺序一致）；
    - 联邦目标接受任意**非空**裸远端工具名（§18.3 原样透传），空后缀 400；
    - 目标取**登记表视图**（含已降级 / 禁用），离线目标仍可预配置策略；跨租户目标不可见（400，不做存在性探针）。
    - **契约无变更**（§18.3「策略维度」原本就是这个形状，本批只补实现）。**验证**见 §6「M10 P0-3 策略端点收口」行。

17. **设置页保存一直 422（2026-10-28 发现并修复，PR #84）**：`PUT /api/v1/settings` 的服务端 DTO 是 `{ "settings": { ... } }`（`platform-admin/src/dto.rs:640`），而前端 `settingsApi.update` 自初版起发的是**扁平 key**，axum 的 `Json` 提取直接返回 **422**。因此「系统设置」页的保存（限流参数与主题切换）在 2026-10-28 之前**始终不可用**，此前没有任何用例覆盖该路径。
    - **修复**：`frontend/src/api/settings.ts` 包一层 `{ settings: data }`；`e2e/17-tool-policy-quota.spec.ts` 覆盖「填 0 → 保存 → 回读 0」后转绿。
    - **教训**：`pnpm verify`（类型/构建）与后端契约不校验请求体形状，只有端到端用例能发现；新增 UI 保存路径时应同时补一条 e2e。

18. **M11 B1：`allowed_schemas` 真生效（2026-10-28）**：契约先冻结（`interfaces.md §8.3`，修订 `guard_sql` 签名 + 预检一致性），再动码。核查结论（开工时已 `grep` 复核）：`execute_query` 只做只读判定（`tools.rs` 调用 `guard_sql` 不带白名单），`list_schemas` / `search_schema` 完全不看 `allowed_schemas`，SQLite 适配器连字段都没有——白名单此前**只在 3 个套 schema 参数的工具上生效**。
    - **守卫**：`Guard` 新增关系访问器 `pre_visit_relation`，取限定名的 schema 段比对白名单；空白名单 = 除系统 schema 外不限；系统 schema（PG `pg_catalog`/`information_schema`/`pg_toast`、MySQL `mysql`/`information_schema`/`performance_schema`/`sys`）默认拒，显式列入才放行。CTE / 子查询 / JOIN / `EXPLAIN` 走同一访问器。未限定名跟随 `search_path`，不做静态解析（`SET` 不在只读白名单内，调用方无法改写）。
    - **发现类工具**：`list_schemas`、`search_schema` 按白名单过滤（PG/MySQL）；SQLite 适配器补 `allowed_schemas` 字段（`with_allowed_schemas`），`list_tables`/`describe_table`/`sample_data` 统一走 `guarded_schema`（默认 `main`）。
    - **预检一致**：`POST /api/v1/mcp/sql/precheck` 传入数据源自己的 `allowed_schemas`，与 `execute_query` 单一来源。
    - **验证**：`cargo fmt --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test -p platform-mcp-server -p platform-datasource -p platform-admin --lib` = 36 / 25 / 57 全通过；**真 PG16**：`platform-admin --test sql_precheck_http` 4/4（新增 HTTP 级 200 + `allowed:false` 用例）；`cargo test -p platform-datasource --test containers --test describe_table_containers --test vault -- --ignored` 5/5（PG 用例内扩出双 schema 白名单断言，含空白名单对照组）。**CI 首跑抓到一处真问题**：新增独立 PG 用例会**再固定映射 5432**，与既有 PG 用例并行时 `Bind for 0.0.0.0:5432 failed`；改为并入既有 PG 用例（单容器、两次注册）后转绿——容器用例**不要新增第二个固定端口的同类容器**。
    - **反向验证**：把 `pre_visit_relation` 改成恒 `Continue` → `system_schemas_are_denied_by_default` / `allow_list_rejects_other_qualified_schemas` / `mysql_three_part_names_check_the_second_to_last_part` 三个用例 FAILED；把 `schema_visible` 改成恒 `true` → `sqlite_schema_allow_list_filters_discovery` FAILED；把预检改回 `&[]` → `precheck_honours_the_datasource_schema_allow_list` FAILED（`left: true, right: false`）。恢复后全部转绿。
    - **未覆盖**：MySQL `SHOW … FROM <schema>` 的 scope 名在 AST 中不是 relation，本批不检查（已写入 §8.3）；`information_schema` 若需在 `execute_query` 中查询，须显式加入白名单（对空白名单数据源是行为变化）。

19. **M11 B2：结果集读取期截断（2026-10-28）**：按 `interfaces.md §19.1`（已冻结，本批未改契约）把三方言的取数从「`fetch_all` 全量物化后裁剪」改为**流式读取、到上限即停**。
    - **API**：`platform-datasource` 新增 `QueryLimits { max_rows, max_bytes }`（`Default` = 1000 / 5 MiB，与 `mcp.max_result_*` 默认一致），`DatabaseAdapter::execute_readonly(&self, sql: &str, limits: QueryLimits)` 取代原来的 `limit: usize`；行上限再夹到 `HARD_FETCH_CAP`(10000)。`platform-mcp-server` 的调用点显式传「策略合成后的 `max_rows` / `max_bytes`」，`enforce_byte_limit` 保留为二次保险。
    - **语义**：收集满 `max_rows` 后再取到一行即标 `truncated = true` 并停止拉取（「多取一行」用于区分「恰好等于上限」与「还有更多」）；字节按 `rows` 数组的 JSON 长度累计（与 `enforce_byte_limit` 同口径），首行即超限时仍返回该行并标截断，不读第二行。**不改写调用方 SQL**（不注入 `LIMIT`）。
    - **可观测**：新增 counter `platform_query_rows_dropped_total{db_type}`（`platform-datasource::ROWS_DROPPED_METRIC`，`metrics.rs` 已 describe），每发生一次因上限停读 +1。
    - **样例工具**：`sample_data` 仍把行数写进 SQL `LIMIT`，改用 `QueryLimits { max_rows: limit, max_bytes: 默认 5 MiB }`，行语义不变（§19.1 #7）。
    - **顺带修掉一个真 bug（本批新用例暴露）**：MySQL 只读数据源的 `fetch` 一直用 `sqlx::query("START TRANSACTION READ ONLY")`，该语句**不支持预处理协议**（服务端 1295 `This command is not supported in the prepared statement protocol yet`），故 `readonly = true`（默认值）的 MySQL 数据源**任何查询都失败**——此前 MySQL 容器用例只跑 `list_tables`，从未走到取数路径。改为 `sqlx::raw_sql`（简单协议）后转绿。
    - **验证**：`cargo fmt --all --check`、`clippy --workspace --all-targets -- -D warnings`、`check --workspace --all-targets` 全绿；`cargo test --workspace` 全绿（`platform-datasource --lib` 30 例，新增 4 例：`rows_exceeding_max_rows_stop_reading` / `result_exactly_at_the_limit_is_not_truncated` / `bytes_exceeding_max_bytes_stop_reading` / `oversized_first_row_is_returned_once`）；**真库**：`platform-datasource --test containers -- --ignored` 2/2 通过（PG 用 `generate_series(1,1000)` 断言 cap=5 截断 + 恰好 5 行不截断 + 300 字节上限；MySQL 对 100 行表断言 cap=3 截断）。
    - **反向用例**：把上限判定改回「忽略调用方 cap、全量读」后 `rows_exceeding_max_rows_stop_reading` 立即 FAILED（`left: 500, right: 10`），恢复后转绿。
    - **未覆盖**：MySQL `SHOW` 走「派生表失败 → 原样重跑」分支的行为仍由 B3 处理，本批只有编译期保证；~~容器夹具沿用既有 testcontainers 默认 `postgres:11-alpine`~~（已在 §7 #21 改为 `postgres:16-alpine` 并断言服务端版本；当时 PG16 口径由 `db-tests` 的 storage 用例覆盖）；`platform_query_rows_dropped_total` 未做端到端抓取断言。
    - **下一波**：~~`interfaces.md §19.2` C2（迁移回滚守卫 + `db status`）~~：✅ 已交付（2026-10-28，见 §7 #27）；~~§19.3 A4~~：✅ 已交付（2026-10-28，见 §7 #28）；~~§19.4 D2~~：✅ 已交付（2026-10-28，见 §7 #29）——**M11 第二批（§19）全部收口**；后续转入 M12 剩余（A1 的 v1/v2 已交付，其余资源记录为 v3；A3/B4/C1/E1–E3）。

20. **M12 特权写操作（`execute_statement`）契约冻结（2026-10-28）**：用户要求「让 Agent 能操作数据源的全部能力」，按仓库规矩**契约先行**——`docs/interfaces.md §20` 已冻结；P1 实现另开 PR。
    - **形态**：新增第 7 个工具 `<datasource_id>_execute_statement`（`BASE_TOOLS` 只读工具不变），独立**读写连接池**，`sqlparser` 拆分多语句在同一连接顺序执行（不用数据库原生多语句协议）。
    - **四重门**：全局 `mcp.privileged_write_enabled`（缺省 false）→ 数据源 `write_enabled`（新列，缺省 false，且要求 `readonly=false`）→ 新权限点 `db:write`（`Permission` 6→7，回退矩阵仅 admin）→ 该工具**必须显式配置策略且 enabled**（对 §10「未配置策略行为不变」的唯一例外）。任一门不满足即从 `tools/list` 消失、直调 404。
    - **安全边界**：租户硬边界不变（跨租户 404）；schema 允许列表沿用 §8.3；**主机能力 denylist 恒拒**（`COPY … PROGRAM`、`pg_read_file` 系列、`lo_import/export`、`LOAD_FILE`、`LOAD DATA INFILE`、`INTO OUTFILE/DUMPFILE`、SQLite `ATTACH/VACUUM INTO`）——这些是主机文件/进程能力，不属数据面。
    - **分期**：P1 = 单/多语句自动提交（DML/DDL/CALL），**TCL 恒 400**（`TransactionControlUnsupported`），避免假事务；P2 = 会话级事务（`Mcp-Session-Id` + 连接钉住，空闲 60s / 单事务 10min，重启即丢弃）。
    - **审计**：每语句一条 `audit_logs`（SQL 截断 4096 字符，`rows_affected` 进 `arguments`，不改列结构），拒绝类调用同样留痕；指标 `platform_privileged_statements_total{db_type,kind,outcome}`。
    - **已确认**：wire 名 `db:write`；P1 拒绝 TCL（P2 做会话事务）；denylist 不可配置。
    - 与 PR #88（B2）同改 `docs/progress.md` 尾部，合并时可能有一处**文本冲突**，按「加法合并」处理即可。
    - **P1 后端已实现（分支 `feat/m12-p1-privileged-write`，待合并；本 PR 基于契约分支）**：
      权限点 `db:write`（`Permission` 6→7，回退矩阵仅 admin）、配置 `mcp.privileged_write_enabled`（缺省 false）、迁移 `010_privileged_write.sql`（`datasources.write_enabled`，缺省 false）、`DataSourceSpec.write_enabled` + 指纹、注册表**独立写池** `write_adapter()`、`DatabaseAdapter::execute_statement`（三方言；`expect_rows` 分流「流式取结果集」与「rows_affected」）、`sql_guard::guard_statements`（多语句拆分 / TCL→400 / 主机能力 denylist / schema 白名单 / 函数黑名单）、第 7 个工具 `<ds>_execute_statement` + 四重门、管理面 `write_enabled` DTO 与「必须同时 readonly=false」校验、网关**逐语句审计**、指标 `platform_privileged_statements_total{db_type,kind,outcome}`。
    - **P1 前端收口（2026-10-28，分支 `feat/m12-p1-frontend`，§20.7 #3/#4）**：
      数据源表单新增「允许写操作（危险）」开关（默认关；只读时点选被拒并提示；开启需二次确认；再打开「只读」会自动收回；`write_enabled` 进创建/更新体），详情页显示「可写」标记；`/mcp-tools` 给写工具加红色「危险」标记，并**跳过只读预检**（只读守卫对 DML 必然回「拒绝」，留着是误导）；`/tool-policies` 增写工具行（未配置策略显示为禁用，并提示「需在此显式启用」）；`/roles` 操作授权补 `db:write`、工具授权补 `execute_statement`。
      **后端小修**：`GET /api/v1/mcp/tools/{name}/policy` 对**未配置**的写工具回 `enabled = false` —— §20.1 #2 的「未配置即禁用」此前只在执行侧生效，管理面会显示一个永远调不通的开关（契约无变更，仍是 §20.7 #2 的形状）。
      **顺带修一个前端竞态**：`/tool-policies` 挂载时的首轮加载与切换数据源触发的加载并行，旧请求晚回会覆盖新选中数据源的行（表现：正在编辑的输入被重置、保存按钮变灰）；改为按自增序号丢弃过期结果（7 个工具后请求变慢，该竞态在 e2e 并行下先暴露）。
      **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` 通过；`platform-admin --test tool_policy_http` **真 PG16 6/6**（新增 1 例）；前端 `pnpm verify`（format/lint/stylelint/type-check/build）全绿；e2e `18-privileged-write` 默认配置 **4 passed / 1 skipped**（连跑两遍一致），全局开关打开（`E2E_PRIVILEGED_WRITE=1`）**4 passed**；关联用例 02/04/05/17/18 `--repeat-each=2` = **18 passed / 2 skipped**。
      **反向用例**：把 `get_tool_policy` 的写工具判定改成恒 `false`（等价于恢复改动前）⇒ `write_tool_policy_is_disabled_until_explicitly_configured` FAILED（`left: Some(true), right: Some(false)`），恢复后转绿。
      **`cargo test --workspace` 的两处非本批失败（已在干净 `main` 上复现 / 已登记）**：① `platform-cli --test reencrypt_pg` 在 `--workspace` 模式下 `Command::new(CARGO_BIN_EXE_platform-cli)` 报 ENOENT，单包或单测跑却通过（`main` 同样失败，属测试自身对工作区构建产物的假设）；② `platform-storage --test repos` 的 retention 用例并行不稳定（见 §7 #15）。
      **遗留**：e2e 需要 stack 里有真 PG（缺省 `127.0.0.1:5432`，可用 `E2E_PG_HOST` / `E2E_PG_PORT` 覆盖）；真 PG16/MySQL **写路径容器用例**当天已补（见 §7 #21）。
    - **P1 已完成**：~~**真 PG16/MySQL 写路径容器用例**~~：✅ 已补（2026-10-28，见 §7 #21，并修出两个真 bug）；~~`CALL` 多结果集~~：✅ P2a（§7 #22）；~~P2 会话事务~~：✅ P2b（§7 #26）。
    - **验证（本 PR）**：`cargo fmt --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` / `cargo test --workspace` 全绿；新增 `platform-mcp-server --test privileged_write` 4 例（四重门隐藏、直调 404、写池落库并可被只读工具读回、TCL/ATTACH 拒绝、策略配置但未启用仍隐藏）；`sql_guard` 新增 host-capability + 多语句分类用例。**反向用例**：去掉「必须显式配置策略」后 `privileged_tool_hidden_unless_all_four_gates_pass` 立即 FAILED，恢复后转绿。

21. **M12 P1 真库写路径用例 + 三个真 bug（2026-10-28）**：按 §20.9 补真 PG16 / MySQL 容器用例；过程中发现并修掉两个「默认只读」失效的守卫缺陷。
    - **新用例**（`platform-datasource/tests/containers.rs`）：在**同一数据源**（`write_enabled=true` / `readonly=false`）上断言「写池可写 + 读池仍拒写」——写池 `INSERT` 返回 `rows_affected=1`，读池能读回该行；同一 `INSERT` 走读池被数据库拒绝（SQLSTATE `25006`）且行未落库；PG 额外覆盖 `expect_rows=true` 的 `INSERT … RETURNING`（`columns` / `rows` 非空）。PG 容器改 `postgres:16-alpine` 并断言 `SHOW server_version` 为 `16.x`，§7 #20 的「真 PG16」不再是口头约定。
    - **bug 1｜PG 只读事务从未生效**：`PgAdapter::fetch` 在**已开启**的事务里执行 `SET LOCAL default_transaction_read_only = on`；该 GUC 只在事务开始时读取，所以只读池实际可写——`execute_readonly("INSERT …")` 返回 `Ok`（新用例直接抓到）。改为事务**首条**语句 `SET TRANSACTION READ ONLY`（排在 `SET LOCAL statement_timeout` 之前）。
    - **bug 2｜写开关把读池一起放开了**：`register_from_spec` 用 `spec.readonly` 建读池，而 `write_enabled` 要求 `readonly=false`，于是开启写的数据源其读池同时变为可写（读工具只剩 SQL 守卫一层防线）。改为 `spec.readonly || spec.write_enabled`，与 §20.2 #3「只读池保持只读」一致；未开写的源行为不变。
    - **bug 3｜SQLite 建库顺序**：读池改只读后，`create_if_missing(false)` 打不开尚不存在的新文件——`platform-mcp-server --test privileged_write` 4 例首跑全红（`unable to open database file`）。改为**先建写池再建读池**（写池负责建文件），复跑 4/4 转绿。
    - **辅助改动**：`tests/support/mod.rs` 新增 `with_optional_port_request`（接受已构造的 `ContainerRequest`，以便 `with_tag` 固定镜像版本），`with_optional_port` 委托给它，原调用点不变。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` 通过；`cargo test -p platform-datasource -p platform-mcp-server --lib` = **30 / 37** 通过；`platform-mcp-server --test privileged_write` = **4/4**；真容器 `cargo test -p platform-datasource --test containers -- --ignored --test-threads=1` = **2/2**（PG 16.x + MySQL 8.1）。
    - **反向用例**：① 把 `SET TRANSACTION READ ONLY` 换回 `SET LOCAL default_transaction_read_only = on` ⇒ PG 用例 FAILED（`read-only pool accepted a write`，`containers.rs:254`）；② 把读池建法改回 `spec.readonly` ⇒ 同一用例 FAILED（同一断言）。两处恢复后均转绿。
    - **未覆盖**：写路径的四重门全链路仍只有 SQLite 用例（`platform-mcp-server --test privileged_write`）；~~`CALL` 多结果集~~：P2a 已交付（§7 #22）；~~P2 会话事务~~：P2b 已交付（§7 #26）。

22. **M12 P2a：`CALL` 多结果集计数（2026-10-28）**：契约先补（`interfaces.md` §20.4 #8 结果形状新增 `additional_result_sets`、§20.8 兼容性、§20.10 拆 P2a/P2b），再动码。
    - **语义**：一条语句产生多个结果集时（实际只有 MySQL `CALL`），`columns` / `rows` 只承载**第一个**，其余只计数；PG / SQLite 恒 `0`（PG 的 `CALL` 不返回结果集）。加法变更，旧客户端忽略即与 P1 等价。
    - **实现**：`StatementOutcome` 增 `additional_result_sets`；MySQL 写路径的 `expect_rows` 分支从 `query().fetch()` 换成 `raw_sql().fetch_many()`（简单协议才能看到全部结果集），新宏 `collect_first_set!` 只收第一组、**其余照常 drain**（不读完会污染连接池），行/字节上限口径与 §19.1 一致；MySQL 在 `CALL` 结束时会多发一个自身状态包，按「首关键字是 `CALL`」扣掉（首跑把 2 组结果集数成 3 组，用例抓到后修正）。`tools.rs` 的结果 JSON 与失败占位都带该字段。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` 通过；`cargo test -p platform-datasource -p platform-mcp-server --lib` = 30 / 37；`platform-mcp-server --test privileged_write` = 4/4；真容器 `--test containers -- --ignored` = **2/2**（MySQL 建 `two_sets()` 存储过程：`CALL` 只回第一组 `first_set=41`，`additional_result_sets == 1`；PG 单结果集恒 0）。
    - **反向用例**：把 `additional_result_sets` 恒置 0（等价于 P1 行为）⇒ MySQL 用例 FAILED（`left: 0, right: 1`），恢复后转绿。
    - **未覆盖**：`additional_result_sets` 只计数不回传内容（契约规定）；PG 无多结果集路径，未造 refcursor 用例；P2b 会话级事务仍未做。

23. **M12 P2b 契约订正并冻结（2026-10-28，仅文档，未动码）**：原 §20.5 写「依赖 MCP 会话（`Mcp-Session-Id`）」，与 §6.1 采用的 `2026-07-28`（**无状态**，移除协议级会话）直接冲突——代码内 `Mcp-Session-Id` 零命中，SDK 2.0 无此能力，网关 `RequestContext` 也不带会话标识。按 §14.1 #4/#8 先改契约再动码，方案改为**平台签发显式句柄**，对协议零依赖。
    - **为什么不能退化成三维键**：`(tenant, user, datasource)` 会让同一用户的两个并发会话共用一条事务，属数据正确性事故；显式句柄让失效模式变成**显式 404**而不是静默串事务。
    - **契约改动**（`interfaces.md`）：§20.5 重写为 5 个子节（句柄与开关 / 输入输出形状 / 生命周期 / 失败与安全语义 / 配置项）；§20.4 #3、#8 补事务指针与顶层 `transaction` 字段；§20.6 补事务审计口径 + 指标 `platform_privileged_transactions_total`；§20.7 补「无管理面/前端改动、仅 description 追加用法」；§20.8 补兼容性与偏离说明；§20.9 新增 6 条反向用例；§20.10 更新 P2b 范围与非目标。
    - **关键决策**：① 开启方式 = **单条 `BEGIN` 调用**返回 `transaction_id`，后续调用携带该字段（不改 `tools/list`、不新增工具）；② 新增部署级开关 `mcp.session_transactions_enabled`（缺省 `false`），**不参与四重门**、只决定 TCL 是否放行；③ 事务内失败/超时**自动 ROLLBACK 并作废句柄**；④ 空闲 60s / 总时长 10min，后台 30s tick + 访问时惰性判定；⑤ 单数据源并发事务上限 `min(写池容量-1, 4)`，超限 409 不排队；⑥ `committed` 新增取值 `pending`。
    - **兼容性**：开关缺省关闭 ⇒ 升级后与 P2a 行为逐字节一致（TCL 仍 400）；新增字段全部为加法，且只在开关打开时出现；无迁移、无库表变更。
    - **验证（文档 PR）**：`git diff --check` 无空白错误；新增小节标题齐全（`§20.5.1`–`§20.5.5`）；引用路径 `docs/f1-protocol-options.md` 存在；`grep` 确认 `interfaces.md` 内 `§20.5.x` 交叉引用全部命中。docs-only PR 按 §10.4 只跑 `docs-ci`。
    - **未做（下一 PR）**：代码实现（`platform-datasource` 事务句柄 / `platform-mcp-server` 事务管理器 + `sql_guard` TCL 放行 / 配置与装配 / 真 PG16 用例）。

24. **并行开发流程加「开工前并行度评估」（2026-10-28，仅文档）**：M12 P2b 的教训是「先按 2–3 个 agent 排了派单，做到一半发现契约前提不存在」——并行被当成默认档，缺一道开工前的判定。现把它变成阻塞步骤。
    - **`CODEBUDDY.md §6`**：在编号列表前插入「第 0 步（阻塞）：先判并行度，再算预算，再派人」，给出**四项硬条件**（文件两两不相交 / 契约已冻结 / 前置已核实 / 无中间产物依赖）与**否决项**（≲300 行、≤5 文件、单一 keystone 改动、只有一个 owner 能跑验证）。结论只有三档：`串行` / `分波并行` / `全并行(N)`，写在派单第一行。原 #1 改为「再按预算派人」。
    - **`team-collaboration.md §14.4（新增）**：判定表（6 个维度 + 判红处置）、三档结论定义、否决项理由、评估产出模板、**重判点**（范围变化 > 20% / 共享文件冲突 / 契约缺口浮现 / 阻塞超一个回报周期 ⇒ 立即重估，必要时把在飞并行降级为串行）、本仓正反案例（P2b 与 M8）。
    - **`§12.1`**：派单模板加 `[并行度]` 行，未填视为串行；**`§9.3 #1`**：先判并行度再算预算；**`§2`**：生命周期表新增「评估」阶段（派单前，责任 lead）。
    - **验证（文档 PR）**：`git diff --check` 无输出；本地复跑 `docs-sanity`（`.cnb.yml:257`）⇒ `docs sanity OK`；`grep` 确认 `§14.4` 标题存在、`CODEBUDDY.md` 与 `team-collaboration.md` 互相引用命中；docs-only PR 按 §10.4 只跑 `docs-ci`。
    - **未做**：没有把判定做成机械门禁（hook 无法判断「任务是否可并行」）；当前靠派单模板强制填 `[并行度]`，若后续仍出现「跳过评估」，再在 `PreToolUse(Bash)` 的 PR body 检查里加一条「并行度」小节要求。

25. **并行开发再挂一道 80% 资源线（2026-10-28，仅文档）**：上一条把「并行度」做成阻塞门禁，但硬条件里只有文件 / 契约 / 前置 / 依赖四项——资源是单独一步，容易演变成「先派人、超了再说」。现把 80% 线升为**第 5 项硬条件**，并明确 `N = min(文件不相交的 agent 数, 预算放得下的并发数)`。
    - **`CODEBUDDY.md §6`**：「四项硬条件」→「五项」，新增 ⑤「加进来后仍在 80% 资源线内（≈12.8 vCPU / 25.6 GiB）」；补一句「N 取两数较小值，资源线是硬上限不是目标值」，并保留「重型（全量编译 / 镜像 / 真 PG / e2e）同时最多 1 个」与运行中 5–10 分钟复核；原 #1「按预算派人」改为引用 ⑤，避免两处各说一遍。
    - **`team-collaboration.md §14.4`**：判定表 #6 从「排队填谷」改为「**不得并行**，不允许超开」；`全并行(N)` 定义补 `min(...)` 公式；新增 **「80% 资源线（硬上限）」** 小节（基准 / 算法 / 实测口径 `uptime`+`free -h`+`docker stats` / 重型独占优先 / 放不下时的正确与错误动作 / 运行中复核阈值）；评估产出模板加 `[资源]` 行；重判点新增第 5 条「实测 > 12.8 vCPU 或 available < 6.4 GiB ⇒ 立即降并发」；**§9.3 #1** 明确 N 必须同时通过「文件不相交」与「80% 线」两道。
    - **验证（文档 PR）**：`git diff --check` 无输出；本地复跑 `docs-sanity`（`.cnb.yml:257`）⇒ `docs sanity OK`；`grep` 确认「五项硬条件」「80% 资源线」「min(文件两两不相交的 agent 数」三处文本存在且互相引用一致。docs-only PR 按 §10.4 只跑 `docs-ci`。
    - **未做**：预算仍是人工核算（`uptime` / `free -h` / `docker stats` 三步手读），没有脚本化采样；沙箱内 `docker stats` 在无容器时无输出，需以 load/available 为准。

26. **M12 P2b：会话事务（平台签发显式句柄）已交付（2026-10-28）**：按 `interfaces.md §20.5`（订正后冻结）实现，**协议零依赖**——不读也不要求任何会话头，握手仍是 `server/discover`。
    - **开关**：新增 `mcp.session_transactions_enabled`（缺省 `false`），**不改变 `tools/list`**，只决定 TCL 是否放行；关闭时 `BEGIN/COMMIT/ROLLBACK/SAVEPOINT` 仍为 400 `TransactionControlUnsupported`，与 P1 逐字节一致。另增 `transaction_idle_timeout_secs`（60）/ `transaction_max_lifetime_secs`（600）/ `max_open_transactions_per_datasource`（4），启动时 fail-fast（`>0`、`idle ≤ lifetime`）。
    - **句柄**：`tx_` + 26 位小写字母数字（`uuid v4` 截取），**不含**租户 / 数据源 / 时间，也不承载权限；绑定 `(tenant, user, datasource)`，不符一律 404 `TransactionNotFound`（未知 / 已结束 / 已过期 / 他人 四类同码同文案）。API Key 的 `user_id` 为空（§18.2），其句柄实际按 tenant + datasource 绑定。
    - **生命周期**：单条 `BEGIN`/`START TRANSACTION` 从**写池**钉住一条连接并返回 id；后续调用携带 id 在同一连接执行；`COMMIT`/`ROLLBACK` 执行后立即归还连接、id 作废；空闲 60s / 总时长 600s **两路判定**（30s 后台 sweep + 每次调用惰性判定）；事务表只在进程内存，重启即丢弃（不补 COMMIT，由数据库回滚断开的连接）。
    - **失败语义**：TCL 必须单独成调用（`BEGIN; INSERT; COMMIT` ⇒ 400 `TransactionRejected`）；嵌套 `BEGIN` 400；`SAVEPOINT` 系列无 id 400；事务内任一语句失败/超时 ⇒ 平台自动 `ROLLBACK`、id 作废，返回 `committed: "none"` + `transaction.state = "aborted"`；四重门与租户边界**每次调用重判**，关闸即回滚该事务（不留悬挂句柄）；被守卫拒绝（400/403）不执行任何语句，事务保持 `open`。
    - **并发**：单数据源同时打开 ≤ `max(1, min(写池 max_connections - 1, 配置上限))`，超限 409 `TransactionLimitReached`，**不排队**（避免 5s 后的莫名超时）。
    - **可观测**：新指标 `platform_privileged_transactions_total{db_type,outcome}`（began / committed / rolled_back / aborted / expired / rejected）；审计沿用**逐语句**，`arguments.transaction_id` 记录句柄（`BEGIN` 调用从响应取值，其余来自请求）；写工具 description 仅在开关打开时追加事务用法。
    - **代码面**：`platform-datasource` 新增 `StatementSession` trait + 三方言实现 + `DatabaseAdapter::begin_session`，并把三条 `execute_statement` 的语句执行抽成与 session 共用的 `pg_statement` / `mysql_statement` / `sqlite_statement`；`platform-mcp-server/src/transactions.rs`（新：配置 / 表 / 30s 回收 / 指标）；`tools.rs` 增 `transaction_id` 入参、顶层 `transaction` 出参与三条执行路径；`sql_guard::guard_statements` 增 `allow_tcl` 形参。
    - **验证**：见 §6「M12 P2b 会话事务」行（fmt / clippy / check 全绿；SQLite 11 例 + 真 PG16 1 例 + P1 4 例不回归 + 4 条反向用例）。
    - **未覆盖**：跨副本共享事务状态（契约要求多副本保持开关 `false`，本批不提供）；`BEGIN` 的隔离级别等修饰符原样下发但无专项用例（§20.10 非目标）；事务内未设数据库侧 `statement_timeout`，只保留调用级 tokio 超时（与 P1 的 MySQL / SQLite 路径一致）；无事务专属 e2e（§20.7 #5 明确无前端/管理面改动）。

27. **M11 C2：迁移回滚守卫 + `db status` 已交付（2026-10-28）**：按 `interfaces.md §19.2`（2026-10-28 冻结，本批**未改契约**）实现；承接 §7 #19 的下一波。
    - **存储层**：新增 `Storage::applied_migrations()`（成功版本升序；`_sqlx_migrations` 表不存在即 42P01 ⇒ 空）、`Storage::unexpected_applied()`（不在本二进制 embedded 集合的版本，升序）与自由函数 `platform_storage::embedded_latest()`；`pending_migrations()` 改为复用 applied 查询，语义与门槛不变。
    - **启动**：`platform-server` 在 **skip 与非 skip 两条分支之前**统一检查 `unexpected_applied()`，非空即 `bail!`，消息与契约逐字一致（`database schema is ahead of this build: N migration(s) not in this binary: [..]; deploy a newer build or restore a backup`）；`PLATFORM_ALLOW_SCHEMA_AHEAD=1|true` 时降级为 `warn!` 继续，其它取值视为未设置。
    - **CLI**：`platform-cli db status [--json]` 只读（**不**走 `connect()` 的 `migrate()`，可指向生产库），退出码 **0** 干净 / **2** 有 pending 或 unexpected / **1** 连接或查询失败（错误进 stderr）；JSON 键固定 `{pending,unexpected,embedded_latest,applied_latest}`。
    - **CI**：`.cnb.yml` 的 `db-tests` stage 新增 `platform-server --test schema_ahead` 一行（用例自建/自删临时库，另起真进程核对退出码与日志，故与其它用例串行）。
    - **验证与反向用例**见 §6「M11 C2 回滚守卫 + `db status`」行；**未覆盖**：`db status` 的系统级用例（现有 render/退出码单测 + 手工实测，未写成 CLI 集成测试）；CI 见 §6 行。

28. **M11 A4：入口硬化 bundle 已交付（2026-10-28）**：按 `interfaces.md §19.3`（2026-10-28 冻结，本批**未改契约**）实现三块；承接 §7 #19 的下一波。
    - **(a) 弱密钥拒绝**：`AppConfig::validate()` 先 trim，再按「占位词（8 个，大小写不敏感）→ 长度 < 16」两条规则拒绝；消息只报规则、**不回显密钥**。
      **与契约示例文案的差异（已记录）**：§19.3(a) 的示例是合并文案 `...must be at least 16 characters and must not be a placeholder`，实现拆成两条更具体的文案（`...must not be a placeholder` / `...must be at least 16 characters`）。原因：占位集合里的词**全部短于 16 字符**，合并检查时删掉占位分支不会改变任何结果，DoD 要求的「去掉占位词检查就变红」无法成立；拆分后 `rejects_placeholder_jwt_secret` 与 `rejects_short_jwt_secret` 各自可单独测红。
      夹具同步：`.env.example` 的 `JWT_SECRET=change-me` → 空值 + `openssl rand -hex 32` 注释；`README.md` 首跑命令与排错表、`docs/local-dev.md` 说明、`platform-core` / `platform-server` 单测里的短 secret（`s3cret-value` / `abc` / `s`）全部改成长度 ≥16 的测试值；`.cnb.yml` 的 `ci-only-not-a-real-secret` / `e2e-only-not-a-real-secret` 按要求保留。
    - **(b) 受信代理下的登录限速键**：新增 `PLATFORM_TRUST_PROXY=1|true`；开启 ⇒ 取 `X-Forwarded-For` **最左**一个可 `IpAddr` 解析的段（端口固定 0，保证同一 IP 的多条连接共用一个桶），头缺失 / 全非法回退 `ConnectInfo`；关闭 ⇒ 恒用对端地址（行为与改动前一致）。键形状、窗口、429 与 401 语义均未变。
    - **(c) 响应安全头**：`deploy/nginx.allinone.conf` 与 `frontend/nginx.conf` 的 `server` 块加 4 个恒发头（`always`）与 CSP（保留 `style-src 'unsafe-inline'`，**无** `unsafe-eval`）；HSTS 按契约不发，由 TLS 终止方自行添加。
    - **验证与反向用例**见 §6「M11 A4 入口硬化 bundle」行；**未覆盖**：TRUST_PROXY 只有 `client_ip` 单元级用例（没有「经真实代理打 /auth/login」的 HTTP 用例）；CSP **没有**真实浏览器验证（e2e 走 Vite dev server，不经过 nginx；本批只有 `nginx -t` + `curl` 头断言）。

29. **M11 D2：审计可读性已交付（2026-10-28）**：按 `interfaces.md §19.4`（2026-10-28 冻结，本批**未改契约**）实现；**M11 第二批（§19）至此全部收口**。
    - **迁移编号订正（与契约字面不同）**：§19.4 #1 写的是 `010_audit_error_reason.sql`，但 `010` 已被 M12 P1 的 `010_privileged_write.sql` 占用；实际落盘为 **`011_audit_error_reason.sql`**（内容与契约一致：只 `ADD COLUMN IF NOT EXISTS error_reason TEXT NULL`，不回填、不改索引）。
    - **写入**：`NewAuditLog` / `AuditRecord` 新增 `error_reason`（builder `with_error_reason`）；`AuditRepo::record` 统一归一化——仅 `error` / `denied` / `rejected` 保留，空串 ⇒ NULL，超长按 **512 字符**（char 边界，无省略号）截断；`ok` 恒 NULL。网关在失败 / 拒绝时写 `error.to_string()`（逐语句 `execute_statement` 取语句级 `error`）。
    - **读取**：`GET /api/v1/audit/logs` 的 `items[*]` 新增 `username`（本租户 `users` 解析，查不到 / 已删 / 非 UUID 文本 ⇒ null）与 `error_reason`；username **每页一次批量查询**（`WHERE tenant_id = $1 AND id = ANY($2)`），不逐行查。
    - **筛选**：新增可选 `datasource_id`（精确匹配）；`tool` / `status` / `from` / `to` / `sort_by` 白名单与默认顺序不变；**CSV 导出与归档列序未动**（新列不进 CSV）。
    - **前端** `/audit`：用户列（`username` 优先，否则 `—` 且 `title` 显示 `user_id`）、失败原因列（hover 全文）、数据源下拉筛选（取 `GET /api/v1/datasources`）、详情抽屉补两项；`zh-CN` / `en-US` 同步（顺手删掉不再使用的 `audit.userId`）。
    - **验证与反向用例**见 §6「M11 D2 审计可读性」行；**未覆盖**：`denied` 状态目前没有生产方（归一化已接受，但无写入路径）；`e2e-ci` 未新增专项 spec（审计页只被 `09-smoke` 覆盖渲染）。

30. **M12 A2：权限点拆分 + 防自提权已交付（2026-10-28）**：契约先冻结（`interfaces.md §21`，并同步 §5.3 与 §11.1 的词表 / 端点权限），再动码。
    - **词表 7 → 9**：新增 `user:manage` / `role:manage`；端点映射 users → `user:manage`、roles → `role:manage`，settings / api-keys / tool-policy 仍 `settings:manage`（本批不拆）；回退矩阵两者均仅 admin。
    - **守卫**：`PATCH /api/v1/users/{id}/role` 改自己 ⇒ **409**（先于任何存储调用）；`PUT /api/v1/roles/{role}/grants` 改自己角色 ⇒ **409**（在既有 admin-400 之后）；均沿用 `PlatformError::Conflict`。
    - **兼容性**：空 `role_grants` 时行为与拆分前一致；**有意的收紧**——显式授予非 admin `settings:manage` 的租户，该角色不再能管理用户 / 角色授权，需改授 `user:manage` / `role:manage`。
    - **前端**：`frontend/src/types/roles.ts::OPERATIONS` 补两项；无新增页面。
    - **验证与反向用例**见 §6「M12 A2 权限点拆分 + 防自提权」行；**未覆盖**：`e2e-ci` 无「编辑角色授权」的 spec（服务端用例覆盖）；API Key 管理仍用 `settings:manage`（§21.1 明确不拆）。

31. **M12 A1：管理员变更审计 + 回滚（v1）已交付（2026-10-28）**：契约先冻结（`interfaces.md §22`），再动码。**v1 只覆盖权限相关写操作**（用户 / 角色授权）；设置、数据源、租户、API Key、外部目标、工具策略与前端页面明确列 v2。
    - **存储**：迁移 `012_admin_changes.sql`（`admin_changes` 表 + tenant/time 索引）；`AdminChangeRepo`（record / query / get / mark_rolled_back），随 `Storage::admin_changes()` 暴露，并注入 `AdminState`。
    - **动作**：`user.create` / `user.role` / `user.delete` / `role_grants.replace` / `admin_change.rollback`；before/after 形状见 §22.1；仅 `user.role` 与 `role_grants.replace` 可回滚。
    - **写入**：原写成功后 best-effort 记录，失败只 `warn!`（不回滚业务写）；actor 取 `ctx.user_id` / `ctx.role`。
    - **读取**：`GET /api/v1/admin-changes`（`audit:read`，本租户，倒序，可分页 + `action` 精确筛选）。
    - **回滚**：`POST /api/v1/admin-changes/{id}/rollback`，权限按动作映射（`user.role` → `user:manage`、`role_grants.replace` → `role:manage`）；404 / 400 / 409 规则见 §22.4；先应用后标记、二次回滚 409、回滚本身留痕。
    - **验证与反向用例**见 §6「M12 A1 管理员变更审计 + 回滚（v1）」行；**未覆盖**：前端页面（v1 仅 API）；其余资源类型的变更记录（v2）。

32. **M12 A1 v2：设置变更回滚 + 变更审计页（2026-10-28）**：按 `interfaces.md §22` 的 v2 增补实现（契约先改：动作表、回滚权限映射、settings 回滚细节、前端验收）。
    - **settings.update**：`PUT /api/v1/settings` 先快照本次涉及的键（此前不存在记 `null`），写成功后记录 before/after，**可回滚**；回滚权限 `settings:manage`。`before=null` 的键回滚时**删除**该行，其热配置不回退（重启 / 下次热加载生效，已写入 §22.5）。`SettingsRepo` 新增 `delete`。
    - **前端** `/admin-changes`：列表（时间 / 操作者+角色 / 动作 / 对象 / 状态）、`action` 精确筛选、详情抽屉（before/after JSON）、可回滚且未回滚项带确认按钮；路由 `admin+operator`（读权限 `audit:read`），菜单 `HistoryOutlined`，中英文案齐全。
    - **仍未覆盖（v3）**：`datasource` / `tenant` / `api-key` / `mcp-external` / `tool-policy` 的变更记录；跨租户汇总视图。→ 前者已由 #34 补齐；后者已由 #46–#47（`interfaces.md §29`）改写为「只读计数汇总」，`admin_changes` 本身仍按租户返回。
    - **验证与反向用例**见 §6「M12 A1 v2 设置变更 + 变更审计页」行。

33. **M12 A1 v3：数据面变更记录 + 回滚（2026-10-29）**：契约先冻结（`interfaces.md §22.7`，同步 §22.1 动作表 / §22.4 权限映射 / §22.5 范围），再动码。**v3 只覆盖数据面**，identity 面留 v3b。
    - **动作（5 个）**：`datasource.create` / `datasource.update` / `datasource.status` / `datasource.delete` / `tool_policy.update`。`datasource.create` 实际是 upsert，覆盖同租户既有行时改记 `datasource.update`，保证「一次写操作一条记录」。
    - **可回滚三项**：`datasource.update`（按 before 的非凭证字段重写，并重开/摘池）、`datasource.status`（改回原状态）、`tool_policy.update`（`before.policy = null` ⇒ 删除策略行、恢复 §10 默认；否则按旧值 upsert 并刷新缓存）。`datasource.create` / `.delete` 不可回滚：删除会级联清 `tool_policies` 与 `kind='datasource'` 授权，凭证也不可复原。
    - **凭证不入日志**：快照只记 `credential_kind`（`credential_ref.type`），不记 `.var` / `.value` / `credential_enc` / `key_version`；回滚因此**不恢复凭证**（有意偏离，换凭证走一次正常 PUT）。
    - **回滚定位**：`tool_policy.update` 的 before/after 带 `{datasource_id, tool, policy}`，不从限定名反解（数据源 id 可含下划线）。权限映射：`datasource.*` → `datasource:write`，`tool_policy.update` → `settings:manage`。
    - **前端**：`/admin-changes` 的 action 筛选词表补 5 项；后端仍按字符串精确匹配，旧前端只是筛不到新动作，不报错。
    - **验证与反向用例**见 §6「M12 A1 v3 数据面变更记录 + 回滚」行。
    - **v3b（后续）**：`tenant` / `api-key` / `mcp-external` 的变更记录已在 §7 #34 交付；~~**跨租户汇总视图**仍不做~~ → 2026-10-29 由 §29 交付（只读计数，不含明细），见 §7 #46。

34. **M12 A1 v3b：身份面与外部目标变更记录 + 回滚（2026-10-29）**：契约先冻结（`interfaces.md §22.8`，同步 §22.1 动作表 / §22.4 权限映射 / §22.5 范围 / §22.6 验收），再动码。
    - **动作（7 个）**：`tenant.create` / `tenant.update` / `tenant.delete`、`api_key.create` / `api_key.revoke`、`mcp_external.create` / `mcp_external.delete`。
    - **可回滚三项**：`tenant.update`（改回旧名）、`api_key.create`（吊销该 key，明文不恢复）、`mcp_external.create`（删除目标并刷新联邦快照）。其余四项不可回滚：创建租户 = 删租户语义、删租户 = 级联 + 归档、吊销密钥不复活、删外部目标的 `auth_ref` 不可复原。
    - **快照不含秘密**：API Key 只记 `name / role / datasource_ids`（无明文、hash）；外部目标只记 `auth_kind`（`auth_ref.type`），不记 `.var` / `.value`；租户只记 `id / name`。
    - **权限复用原端点**：`tenant.*` 走 `tenant:manage` + default 租户守卫（`authorize_operator` 提为 `pub(crate)`）；`api_key.*` → `settings:manage`；`mcp_external.*` → `datasource:write`。
    - **存储**：`ApiKeyRepo::get_in_tenant`（吊销前取快照，跨租户 = None）。
    - **前端**：`/admin-changes` 的 action 筛选词表再补 7 项。
    - **验证与反向用例**见 §6「M12 A1 v3b 身份面与外部目标变更记录 + 回滚」行。
    - **仍未覆盖**：~~跨租户汇总视图（不做，见 §22.5）~~ → 2026-10-29 由 `interfaces.md §29` 交付（只读计数汇总）；`admin_changes` 仍按租户返回。

35. **M12 A3：令牌吊销 + 降权即时生效（2026-10-29）**：契约先冻结（`interfaces.md §23`，并同步 §22.1 / §22.6 的 `user.revoke_tokens`），再动码。
    - **存储**：迁移 `013_user_token_version.sql`（`users.token_version`，默认 0）；`UserRepo::bump_token_version`（原子 +1，跨租户返回 `None`）。
    - **令牌**：`Claims.ver`（序列化名 `ver`，缺失按 0 ⇒ 升级后旧令牌继续有效）；登录改走 `issue_token_with_version`。
    - **每请求复核**：`platform-auth::IdentityGuard`；`platform-gateway::DbIdentity` 用 `UserRepo` 实现，**角色 / 租户取自数据库行**，用户不存在或版本不符 ⇒ 401（统一不区分原因），并计数 `platform_token_rejected_total{missing_user|version_mismatch}`。REST 的 `require_auth` 与 MCP 的 `JwtSdkAuthProvider` 共用 `platform-server` 装配的同一实例。
    - **端点**：`POST /api/v1/users/{id}/tokens/revoke`（`user:manage`、本租户、204、幂等），记 `user.revoke_tokens`（不可回滚）。角色变更不自动 bump（降权已由库内角色即时生效）。
    - **兼容性**：纯加法；无响应字段 / 错误码变化；升级不强制重登。
    - **代价**：每个受保护请求多一次 `users` 主键查询（与 API Key 路径同量级），无进程内缓存（避免多副本失效窗口）。
    - **未覆盖**：前端没有「吊销会话」按钮（本批只开放 API / CLI 可用）；真集群多副本未实测。

36. **M12 E3：用量可见（2026-10-29）**：契约先冻结（`interfaces.md §24`），再动码。
    - **端点**：`GET /api/v1/usage?days=<1..=90>`（缺省 7），权限 `datasource:read`，仅本租户；返回 `total` + `by_day`（升序）+ `by_tool` / `by_datasource`（降序，各前 20）。
    - **口径**：唯一来源 `tool_usage_daily`（与配额判定同一张表）；被限流 / 拒绝 / 404 的调用不计入；无预聚合、无缓存。跨租户只在 §29 的独立路由上做**计数**汇总，用量端点本身仍严格按租户。
    - **存储**：`QuotaRepo::summary`（4 条聚合 SQL，全部带 `tenant_id`）；`UsageBucket` / `UsageSummary` 由 `platform-storage` 导出。
    - **装配**：`AdminState` 新增 `quota: QuotaRepo`（构造参数 +1，main 与测试脚手架同步）。
    - **前端**：`api/usage.ts` + Dashboard「工具调用排行（本租户）」卡片（随 7/30 天切换刷新）；中英文案齐全。
    - **验证与反向用例**见 §6「M12 E3 用量可见」行。
    - **未覆盖**：独立「用量」页面与 e2e spec；跨租户平台视图（§24.2 明确不做）。

37. **M12 B4：列级脱敏（2026-10-29）**：契约先冻结（`interfaces.md §25`），再动码。
    - **存储**：迁移 `014_column_masks.sql`（`tenant_id, datasource_id, column_name, strategy`，PK 前三列）；`ColumnMaskRepo::{list, replace}`，策略 `full` / `partial` / `null`。
    - **按列名匹配**：结果集只有列名、没有表归属（别名 / JOIN / 子查询），故**有意粗粒度**——同名不同列一起掩码，宁可多掩。
    - **执行点**：`McpRouter::dispatch` 出口统一掩码（MCP 端口与 REST 镜像同口径）；只处理同时含 `columns` + `rows` 的对象，写工具的 `statements[].rows` 一并覆盖；**策略读取失败 ⇒ 调用失败（fail-closed）**，不会漏出未掩码数据。
    - **管理 API**：`GET/PUT /api/v1/datasources/{id}/column-masks`（`datasource:read` / `datasource:write`，跨租户 404，整体替换，列名小写归一、重复 400）。
    - **装配**：`AdminState` 增加 `column_masks`；`platform-server` 给 router 挂 `DbMaskProvider`（每调用一次主键前缀查询，无缓存窗口）。
    - **非目标（写入 §25.5）**：前端页面、按表 / 按角色策略、正则 / 哈希策略、审计行记录掩码列、审计导出脱敏。
    - **未覆盖**：前端管理页与 e2e；真集群。

38. **M12 C1：备份与恢复（2026-10-29）**：契约先冻结（`interfaces.md §26`），再动码。
    - **CLI**：`platform-cli db backup --out DIR` / `db restore --from FILE --force`；退出码 0/1/2（2 = 用法拒绝）。
    - **连接参数**：libpq 不解析 URL，CLI 用 `PgConnectOptions` 拆成 `PGHOST/PGPORT/PGUSER/PGDATABASE/PGSSLMODE`，密码单独 percent-decode 后走 `PGPASSWORD` —— **URL 不进 argv、不落日志**；`pg_restore` 另需显式 `-d <dbname>`。
    - **产物**：`pg_dump --format=custom --no-owner --no-privileges` 写临时文件后原子改名；`MANIFEST.txt` 记 `created_at/file/bytes/sha256/tool`；失败清理半成品。
    - **恢复**：`--clean --if-exists --no-owner --no-privileges --exit-on-error`，缺 `--force` 直接退出 2（不调用 `pg_restore`）。
    - **实测发现的版本坑**：PG17 的 `pg_restore` 会向 PG16 发 `SET transaction_timeout = 0` ⇒ `unrecognized configuration parameter`。故镜像从 PGDG 装 **16**，契约改为「客户端主版本必须等于服务端」。
    - **runbook**：`docs/backup-restore.md`（前置检查 / 备份 / 先演练后切主库 / 停写窗口 / 已知限制）。
    - **未覆盖**：定时备份（CronJob 交给编排）、S3 直传、PITR；`image-build-ci` 与真集群未实测。

39. **M12 E2：权限试算（2026-10-29，切片 1）**：契约先冻结（`interfaces.md §27`），再动码。
    - **端点**：`GET /api/v1/users/{id}/permissions`（`user:manage`，仅本租户，404 不泄露存在性）；返回 `{user_id, tenant_id, role, operations[], tools[]}`。
    - **一致性**：operations 穷举 `Permission::ALL` 走**同一个** `GrantStore` 规则；tools 走**同一个** `McpRouter::list_tools`，因此结果与「该用户真拿令牌调用」一致（不是另写一套判定）。
    - **只读**：不签发令牌、不写状态、不进审计；主体 `datasource_ids` 取空（用户没有该属性，只有 API Key 有）。
    - **边界**：本批不做跨租户治理；P0-1 的租户硬边界不变。→ **后续（2026-10-29）**：dev-plan-v4 §9 待决策 2 已决，落地为 §29（只读计数汇总）与 §30（限时只读支持访问），见 §7 #45–#47、#50–#51；两份契约都不放宽数据面。
    - **验证与反向用例**见 §6「M12 E2 权限试算」行。
    - **未覆盖**：前端入口（用户页「查看权限」抽屉）、e2e；跨租户治理。

40. **B4 前端：列脱敏抽屉（2026-10-29）**：把 §25 的 API 接进数据源列表，补齐「脱敏可演示」。
    - **入口**：数据源列表行操作新增「列脱敏」（`data-testid=ds-mask`），抽屉内可添加列（小写归一、重复提示）、选策略（全掩码 / 保留首尾 / 置空）、删除行、整体保存（`PUT /datasources/{id}/column-masks`）。
    - **组件**：`views/datasource/components/ColumnMaskDrawer.vue` + `api/columnMasks.ts`；中英文案（`masks.*`）齐全。
    - **e2e**：`19-column-masks.spec.ts` 覆盖「建数据源 → 加掩码 → 保存 → 重开可见 → 删除回空态」。
    - **边界**：UI 不改变掩码语义；保存是整体替换（与服务端 §25.3 一致）。
    - **未覆盖**：策略预览（展示脱敏后的样例值）、按表 / 按角色粒度。

41. **E1 设计稿 + 4 项决策（2026-10-29，文档）**：新增 `docs/e1-replay-design.md` —— 审计→fixture→回放→diff 的完整设计。**§8 的 4 个待决策项已定稿**（取舍理由与弃用方案一并写入）：
    - **捕获环境 = 运行时生成 SQLite 种子库**（`replay seed`，dataset 版本写在代码里）：零外部依赖、种子是可 review 的代码而非 100KB 二进制；弃用 PG 容器（端口 / 起停成本，且 `db-tests` 已占 5432）与提交 .sqlite（不可 diff）。
    - **fixture 进 git**（`fixtures/replay/`），泄漏风险改用**配置**消除：`datasource` 必须是 `fixtures/replay/datasets.json` 登记过的别名，生产数据源不在白名单 ⇒ capture 根本录不到。
    - **CI = `backend-ci` 新增 `replay` stage**（复用 `$BACKEND_CACHE_IMAGE` 与 `db-tests` 的 PG 口径，增量约 1 分钟）；弃用独立 `replay-ci`（要重做 cache image + hydrate，冷节点 2–4 分钟，按 §9 预算不划算）。
    - **E1a 即阻断，不设「只报告」**：3 条只读用例 + 确定性种子已把不确定性设计掉；反误红靠「dataset 不符 / 别名未登记 ⇒ exit 2 报环境未就绪」与「`stable_order=false` 时按排序后首行算哈希」。**dataset 不符不再 SKIP**——同仓 fixture 与种子生成器不一致本身就是待修的错。
    - **尚未动码、未冻结契约**：实现前先把 §8 的 4 条契约影响落成 `interfaces.md §28`。

42. **M12 E1a：审计回放回归集（2026-10-29）**：契约先冻结（`interfaces.md §28`），再动码。
    - **CLI**：`platform-cli replay seed --out DIR`（生成确定性 sqlite，dataset `sqlite-seed-v1`，种子即代码）与 `replay run --file F [--datasets P] [--base-url U] [--json]`；凭证只读 `PLATFORM_REPLAY_USERNAME/PASSWORD`，令牌只在内存里用。
    - **白名单**：`fixtures/replay/datasets.json` 是唯一别名登记处；fixture 的 `datasource` 不在白名单 ⇒ 退出码 2 且**不发生任何调用** —— 生产数据源结构上进不了 fixture。
    - **判定维度**：`status` / `error_code` / `columns`（小写集合比较）/ `row_count` / `first_row_hash`（`stable_order=false` 时按排序后首行）；`duration_ms` 与错误文本只进报告。
    - **退出码**：0 全 PASS；1 有 FAIL；2 环境/用法错（dataset 未知、别名未登记、role 不符、登录失败、fixture 含写工具 ⇒ `SKIP(unsafe)`）。**没有静默跳过**。
    - **范围收紧（实测得出）**：只支持表格型结果（`{columns, rows}`）⇒ 实际可回放 `execute_query` / `sample_data`；`list_tables` / `describe_table` 等返回数组或对象，按用法错误拒绝，留 E1b 引入 `payload_shape`。
    - **CI**：`backend-ci` 新增 `replay` stage（起 PG16 5433 → migrate → seed → `datasource add` → 建回放账号 → 起 server → `replay run`），阻断合并；`ifModify` 加 `fixtures/**`。
    - **未覆盖**：`replay capture`（E1b，审计筛选 + 捕获重放）、非表格工具、跨租户回放。

43. **M12 E1b：审计捕获（2026-10-29）**：契约先冻结（`interfaces.md §28.8`），再动码。
    - **CLI**：`platform-cli replay capture --out F --datasource ALIAS [--since 24h] [--limit 20] [--role R] [--audit-only] [--force]`；只读 `audit_logs`（tenant + datasource + 时间窗），逐条重放补齐期望。
    - **筛选与去重**：只留 `execute_query` / `sample_data`；`execute_statement` 与目录类工具跳过并计数；按 `(tool, params)` 去重保留最新，输出按时间升序（fixture 可 diff）。
    - **捕获与回退**：正常写 `mode=captured` 全维期望；某条重放失败则降级为 `mode=audit-only`（status + row_count 取自审计行），摘要里计回退数。`stable_order` 由「`execute_query` 且 SQL 含 `ORDER BY`」推导。
    - **白名单前置**：别名不在 `datasets.json` ⇒ exit 2 **且不查审计**；窗口内没有可回放调用同样 exit 2（否则空 fixture 会让 `replay run` 空转为绿）。
    - **活体验证**：5 次真实调用（含重复与 `list_tables`）→ 捕获 3 条 → `replay run` 3/3 PASS；捕获出的 hash 与手写 fixture 逐字节一致。
    - **未覆盖**：capture 不进 CI 门禁（没有审计日志可捕获，fixture 仍需人工评审后提交）；跨租户捕获；非表格工具的 `payload_shape`。

44. **A3/E2 前端补口（2026-10-29）**：把已冻结但只开放 API 的两项能力接进用户页（§23.3 吊销、§27 权限试算）。
    - **权限抽屉**：行操作「权限」→ `GET /users/{id}/permissions`；展示 role / tenant / 生效 operations / 可见 tools，底部标注「只读试算，与真调用一致」。空态区分「没有可用操作」与「没有可见工具」。
    - **吊销会话**：行操作「吊销会话」+ 二次确认 → `POST /users/{id}/tokens/revoke`；成功后提示，该用户旧令牌下一个请求即 401（幂等，可重复点）。
    - **API 层**：新增 `api/permissions.ts`；`api/users.ts` 增 `revokeTokens`。
    - **i18n**：`users.permissions` / `revoke` / `revokeConfirm` / `revoked` 与 `users.perms.*` 中英文齐全。
    - **e2e**：`20-users-permissions.spec.ts` 覆盖「建 viewer → 抽屉断言 → 吊销 → 401 → 清理」；用自建用户，避免踢掉自己的会话。
    - **未覆盖**：E2 切片 2（跨租户治理视图，产品/安全决策）、列脱敏策略预览。

45. **E2 切片 2 决策：跨租户治理视图（2026-10-29，文档）**：新增 `docs/e2-slice2-decision.md`，把 `dev-plan-v4` §9 待决策 2 定成可实施方案（**未动码**；2a 才冻结 `interfaces.md §29`）。
    - **D1 只读汇总**：每租户 9 个字段封顶（tenant_id / name / created_at / datasources / users / api_keys / mcp_targets / usage.calls / last_admin_change_at），不含配置、凭证、用户名或任何查询结果。**不做**明细开放——那要在 ~30 个既有 handler 上引入「目标租户」覆写，正是 P0-1（`20b9071`）修过的形状。
    - **D2 独立命名空间** `/api/v1/platform/*`：跨租户面收敛成一条路由、一个模块，可枚举可 review 可整体回滚；既有 handler 一行不改 ⇒ P0-1 零回归。弃用 `?tenant=` 覆写 `ctx.tenant_id`。
    - **D3 复用 `authorize_operator`**（`tenant:manage` + `ctx.tenant_id == default`）：该 guard 今天已守着跨租户**删租户**，只读汇总不可能更危险；§21 词表维持 9 个权限点，不新增 `platform:read`（否则要动矩阵、前端与现网 `role_grants` 语义，零安全收益）。
    - **D4 复用 `admin_changes` 留痕**（`action=platform.tenant_overview`、`reversible=false`、`after={days,scope}`）：`reversible=false` 是现成的「记录但拒绝回滚」路径（`handlers/admin_changes.rs:93`），不新建表、不加迁移；弃用 `audit_logs`（那是 MCP 调用日志，会污染审计语义，还会被 `replay capture` 当成不可回放工具跳过）。
    - **顺带发现的契约漏记**：§18.1「管理面可以『看所有租户』」目前只兑现到租户清单/元数据（`GET /tenants` 等），不含租户内资源——2a 需同批收紧措辞（`§14.1 #9`）。
    - **下一步**：2a = 冻结 §29 + 后端端点（5 条 `GROUP BY` 聚合 + 留痕）+ 真 PG 用例 + 5 条反向用例；2b = 「平台」页 + 变更页读写文案；support-access（限时只读排障）另立决策。
    - **CI**：PR #129 全部 success（`docs-ci` 6.1s；`backend-ci` / `frontend-ci` / `e2e-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 按 `team-collaboration.md §10.4` 的 `ifModify` 跳过），合并 `e4251fa`。

46. **M12 E2 切片 2：跨租户治理视图（2026-10-29）**：契约先冻结（`interfaces.md §29`，并把 §18.1 的「管理面可以看所有租户」收紧为「默认按租户隔离 + 两处显式例外」），再动码。
    - **端点**：`GET /api/v1/platform/tenants/overview?days=&page=&page_size=`；守卫复用 `authorize_operator`（`tenant:manage` + 调用者租户 == `default`）。这是管理面**唯一**的跨租户读取面。
    - **只读汇总**：每租户 9 个字段封顶（datasources / users / api_keys / mcp_targets 四个计数 + `usage.calls` + `last_admin_change_at` + id / name / created_at）；键集用例逐字断言，加字段即变红。
    - **查询成本**：租户分页 1 条 + 每张表 1 条 `GROUP BY … = ANY($1)`，共 6 条，与页大小无关，不做 N+1（`TenantRepo::overview_page`）。
    - **口径一致**：`usage.calls` 仍取自 `tool_usage_daily`（§24.2），窗口 `days ∈ 1..=90` 与 §24.1 相同；被拒 / 限流 / 404 不计。
    - **留痕**：每次**成功**读取写 `admin_changes`（`action=platform.tenant_overview`、`reversible=false`、`after={days,scope}`），复用既有「记录但拒绝回滚」路径，无新表、无迁移。
    - **不碰数据面**：既有 handler 一行未改，§18.1 的双租户用例保持绿。
    - **未覆盖**：前端「平台」页与变更页读写文案（2b，见 #47）；跨租户明细 / support-access（另立决策）。
    - **CI**：PR #131 全部 success（`backend-ci` **6m31s**——含 `db-tests` 与 `replay` stage 实跑；`e2e-ci` 3m44s / `coverage-ci` 1m21s / `docs-ci` 4.4s；`frontend-ci` / `security-ci` / `image-build-ci` 按 `ifModify` 跳过），合并 `2ea7488`。

47. **E2 切片 2 前端：平台概览页（2026-10-29）**：把 §29 的只读汇总接进控制台，并顺手把「读操作」在变更审计里区分出来。
    - **页面**：`/platform`（一级菜单「平台概览」，`roles: ['admin']`）。列 = 租户 / 名称 / 创建时间 / 数据源 / 用户 / Agent 密钥 / 外部 MCP / 调用量 / 最近变更；顶部说明窗口与口径（`{from} ~ {to}`，每次读取都会留痕）。
    - **窗口**：`days` 7 / 30 / 90 下拉，切换回第 1 页重拉（§29.2 的 `days ∈ 1..=90`）。
    - **403 语义**：非 default 租户的 admin 会拿到 403，页面渲染 `a-result status="403"` + 「仅 default 租户管理员开放」；不当作加载失败，也不弹错误 toast。
    - **变更审计**：`platform.tenant_overview` 进动作筛选；状态列新增蓝标「读操作」，排在「可回滚 / 不可回滚 / 已回滚」之前，避免运维误以为回滚能力丢失。
    - **API/类型层**：`api/platform.ts`、`types/platform.ts`；i18n `menu.platform` + `platform.*` + `adminChanges.readOnly` 中英文齐全。
    - **e2e**：`21-platform-overview.spec.ts` 覆盖菜单入口 → 表格 → 切窗口 → 审计留痕 → 变更页「读操作」标签。
    - **未覆盖**：`days` 非法值的 UI 兜底（下拉固定选项，构造不出来）、非 default 租户的 403 页面（需他租户登录态，权限边界由后端真 PG 用例守）。

48. **B4 补口：列脱敏策略试算（2026-10-29）**：契约先冻结（`interfaces.md §25.8`），再动码。
    - **端点**：`POST /api/v1/datasources/{id}/column-masks/preview`（`datasource:read`，跨租户 / 不存在 404）。**纯函数**：不连数据源、不查表、不写状态、不写审计。
    - **一致性地基**：`masked` 直接调用 `platform_gateway::masking::mask_value`——与 dispatch 出口同一实现，复制一套规则会被反向用例挡住。
    - **可预览未保存的策略**：`strategy` 选填；省略时用该列已保存策略（无掩码 ⇒ 400），显式传 `full|partial|null` 则无需先落库——这正是抽屉保存前试算的前提。
    - **边界**：`value` ≤ 256 字符（超出 400）；列名大小写不敏感；`null` 在线上是真 JSON `null` 而不是字符串。
    - **前端**：抽屉每行「试算」→ 弹窗输入样例 → 显示脱敏结果（`mask-preview*` testid），策略取当前行（可未保存）。
    - **首跑红 → 根因 → 修复**：e2e 一开弹窗整页「页面出错了」，控制台 `Message compilation error: Invalid linked format`——i18n 文案里的 `alice@example.com` 被 vue-i18n 当成 linked message；改成 `alice{'@'}example.com` 后转绿。
    - **未覆盖**：表级 / 按角色粒度的预览（掩码只按列名，不区分表）；真集群。

49. **支持访问决策 + 契约冻结（2026-10-29，文档）**：新增 `docs/support-access-decision.md` 与 `interfaces.md §30`（**未动码**，实现另开 PR）。
    - **D1 服务端会话 + `X-Support-Session` 头**：不签发第二枚令牌——可秒级吊销（一行 UPDATE），也没有可被拷走的凭据；弃用「签支持令牌」（吊销要再发明一套）与「裸头覆写」（没有生命周期）。
    - **D2 只在认证中间件换 `ctx.tenant_id`**：既有 handler 一行不改，读到的就是目标租户——与 §29 否掉的「给 30 个 handler 加目标租户参数」正好对照。
    - **D3 只读**：带会话的非 GET 一律 403（含 `/api/v1/mcp/*` 的 POST）；**MCP 端口 3001 不认该头**，支持会话对数据面没有任何效力。
    - **D4 谁能开**：复用 `authorize_operator`（与 §5.4 / §29 同一守卫）；`reason` 必填 ≥ 8 字符，`ttl_secs` 60..=3600、缺省 900。
    - **D5 审计**：开 / 关各写一行 `admin_changes`（`support.open` / `support.close`，`reversible=false`）；逐请求只进 `tracing`，不写库、不加指标（人工动作低频，会话行本身可查可告警）。
    - **下一步**：30a = 迁移 `015` + `SupportSessionRepo` + 中间件 + 三个端点 + 真 PG 用例 + 8 条验收/反向用例；30b = 前端横幅与入口。

50. **E2 30a：支持访问后端（2026-10-29）**：契约先冻结（`interfaces.md §30`，PR #137），再动码。
    - **存储**：迁移 `015_support_sessions.sql` + `SupportSessionRepo`（`create` / `resolve_active` / `list_active` / `revoke`）。有效性由行推导（`revoked_at IS NULL AND expires_at > NOW()`），无需定时任务。
    - **强制点**：认证中间件里一处——校验会话（存在 / 属本人 / 属本租户 / 未吊销 / 未过期，任一失败统一 403）→ 换 `ctx.tenant_id`、角色规约 `viewer` → 非 GET 直接 403「read-only」。既有 handler 一行未改。
    - **端点**：`POST/GET /api/v1/platform/support-sessions`、`DELETE /api/v1/platform/support-sessions/{id}`；守卫复用 `authorize_operator`；理由 8..=200 字符、TTL 60..=3600、缺省 900。
    - **审计**：开 / 关各写 `admin_changes`（`support.open` / `support.close`、`target=<目标租户>`、`reversible=false`）；逐请求只 `tracing::info!`。
    - **实测要点**：去掉非 GET 拦截后，工具调用会直达 handler（`404 tool not found`）——证明「viewer 角色」挡不住数据面，必须靠这一条显式只读门。
    - **未覆盖**：前端入口 / 横幅（30b）；双人复核；按数据源细粒度授权；真集群。

51. **E2 30b：支持访问前端（2026-10-29）**：把 §30 的只读窗口接进控制台。
    - **入口**：平台概览每行「支持访问」→ 弹窗选时长（15/30/60 分钟）+ 填理由（< 8 字符前端先拦）→ `POST /platform/support-sessions`。
    - **横幅**：`SupportBanner` 挂在 `BasicLayout`，显示目标租户 + `剩余 mm:ss` + 「结束」；到期自动清本地状态（服务端每次请求另有一道判定）。
    - **请求头**：`request.ts` 统一挂 `X-Support-Session`，只对非 `/auth/*`、非 `/platform/*` 路径生效——前者要「我是谁」，后者是开窗/关窗本身。
    - **刷新恢复**：会话存 `sessionStorage`；`SupportBanner` 挂载时用 `GET /platform/support-sessions` 校正，本地有服务端无则清掉。
    - **e2e**：`22-support-access.spec.ts` 覆盖 UI 开窗 + 横幅 + 读切租户 + 写 403 + 结束；租户自建、`finally` 删除。
    - **未覆盖**：多标签页同步（同一浏览器两个标签各自持有会话，结束只影响当前标签的本地状态）；真集群。

52. **M11 C3：自检端点与探针分离（2026-10-29）**：契约先冻结（`interfaces.md §31`），再动码。
    - **端点**：`GET /api/v1/system/check`——未认证（探针带不了 JWT）、只读；200 与 503 同一响应形状。
    - **五项固定检查**：`database`（`SELECT 1`）/ `schema`（pending 与 unexpected 均为空）/ `master_key`（加解密往返）/ `archive_dir`（建目录 + 写探测文件）/ `pools`（信息项，不参与判定——上游库挂了不该摘本实例流量）；每项独立 2s 超时。
    - **安全**：`detail` 只放分类性短原因（`query failed` / `timeout` / `directory is not writable`），不回显 driver 消息、DSN、路径或 SQL 文本——该端点等价公开。
    - **探针分离**：readiness → `/system/check`，liveness 仍 `/health`；DB 抖动只把 Pod 摘出 Service，不再重启。
    - **新增依赖**：`platform-server` 加 `secrecy`（仅为校验主密钥往返时读 `SecretString`）。
    - **未覆盖**：真集群（`deploy/k8s/SMOKE-TEST.md` 已补「依赖降级」判定行，需真实环境执行）。

53. **M11 B3：MySQL 语句超时兜底修正（2026-10-29）**：契约先冻结（`interfaces.md §32`），再动码。
    - **复核结论（推翻了清单里的描述）**：PG 早已在事务内 `SET LOCAL statement_timeout`（`adapter.rs:468/706`），MySQL 也早已用 `/*+ MAX_EXECUTION_TIME */` 包派生表——清单说的「超时只包在 tokio 外层」对这两个方言不成立；SQLite 才是真的没有语句级超时。
    - **真正的缺陷**：MySQL 包装失败后的**兜底会把任何错误当成「不能包装」而原样重跑**，于是 3024（超时）被吞掉、慢查询无超时跑到底。
    - **修正**：新增 `mysql_wrappable`（跳过前导 `--` / `#` / `/* */` 注释后按首个关键字判定 SELECT / WITH）；只有不可包装的语句才走原样路径，可包装语句失败即失败。顺带在包装前剥掉尾部分号（合法但不属于派生表语法）。
    - **未覆盖**：SQLite 语句级超时（sqlx 未暴露 `sqlite3_interrupt`，契约里写明只有外层 deadline）；`execute_statement` 写路径不加超时（`max_execution_time` 只作用于 SELECT）。

54. **M11 D1：仪表盘统计后端口（2026-10-29）**：契约先冻结（`interfaces.md §33`），再动码。
    - **端点**：`GET /api/v1/dashboard/summary?days=<1..=90>`（缺省 7），`datasource:read`，仅本租户。
    - **口径**：唯一来源 `audit_logs`；`from` = 今天-(days-1) 的 UTC 00:00、`to` = 现在；`calls` 含失败，`failed` 计 `status <> 'ok'`；`avg_duration_ms` 只按有 `duration_ms` 的样本加权（不是「把缺样本当 0」）。
    - **`by_day` 补齐缺失日期**，长度恒等于 `days`；`today_calls` 与 `days` 无关。
    - **前端**：删掉客户端 `buildTrend` 与「最近 500 条」切片，趋势 / 今日调用 / 平均耗时全部改读该端点；`recent` 仍走审计分页（10 条）。
    - **与 §24 的区别写进契约**：用量端点来自配额计数器（只计成功进入治理层的调用），本节来自审计日志（含失败）——两个数字本来就不该相等。
    - **未覆盖**：大流量下的聚合耗时（单条 `GROUP BY`，无缓存/预聚合）；真集群。

55. **F1 收尾：协议口径与客户端片段（2026-10-29）**：把 `docs/f1-protocol-options.md` §3「两条零成本收尾」的最后一项补上（(a) 文档订正 2026-10-15 已完成）。
    - **口径**：`mcpDebug.protoNotice` 中英文同时改为「当前稳定规范 2026-07-28（无状态、无 `initialize`）」+ 三项要求（`server/discover` / `Mcp-Method` / `params._meta` 的 `protocolVersion` 与 `clientCapabilities`）+ 「上一稳定版 2025-11-25；带协商开关可探测」。
    - **片段**：stdio 片段原写 `command: '<平台 stdio 入口>'`，但发行版只有 `platform-server`(HTTP/SSE) 与 `platform-cli`，`serve_stdio` 仅是库函数——改为显式说明「需自行嵌入」，`env` 键从 `PLATFORM_JWT_SECRET`（服务端校验用）改为 `PLATFORM_TOKEN`（客户端持有）。
    - **防回归**：e2e `12-debug` 新增断言，包含「不得再出现『草稿』」与「stdio 片段必须含 `serve_stdio`」。
    - **未覆盖**：真集群；客户端实测（Claude/Cursor 的协商开关）仍属 f1 §5 的待核实项，按决策是 B2 触发时再做。

56. **文档校对：清理漂移 + 把新套件纳入 CI 门禁（2026-10-29）**：全量过了一遍 `docs/` 下的计划与契约文档，逐条与代码/流水线核对，修掉 9 类漂移。
    - **`progress.md` 头部**：仍写 2026-10-28 / M10 → 改为当前的 2026-10-29 / M11+M12 全部收口，历史批次压成一行基线。
    - **`progress.md` #13 遗留**：两条「待补」已不成立——API Key 的 HTTP 全链路用例 `api_keys_http` 8 例 + e2e `15-api-keys`（按用例名逐条核对）；租户硬边界的判定在 `DataSourceRegistry` 过滤层、不触 SQL，真 PG 变体不再是欠账。
    - **跨租户表述**：`interfaces.md §22.5 / §24.2 / §27` 与 `progress.md` 5 处仍写「跨租户汇总不做 / §9 待决策 2 未定」→ 统一改为「本端点仍按租户；跨租户在 §29 / §30 的独立路由上，且不含明细」。
    - **`dev-plan-v4`**：§3 / §4 两张表加状态横幅（9 条与 8 条均已交付）；§9 四条待决策补结论（API Key 用 `Bearer pk_...`、结果集选流式、备份用本地卷、脱敏选列级）；B3 行按复核结论改写。
    - **`dev-plan-v3`**：CI5 对账行仍写「未做 SBOM / Helm-HPA」→ 改为已交付（同文档下方两行即证据）；BE5「细节待补」→ 补交付说明。
    - **`dev-plan-v2`**：§2 顶部「仍未完成：F1、B4」→ 两者均已交付（F1 简报 + 2026-10-29 收尾；B4 多租户 UI 2026-10-15）。
    - **`interfaces.md §20.2`**：括号里「§19.4 D2 的 `010_...` 尚未开工」与事实相反（010 是 `010_privileged_write.sql`，D2 取 011）→ 按实际编号重写。
    - **决策/设计稿状态行**：`e2-slice2-decision` / `support-access-decision` / `e1-replay-design` 仍写「未动码/实现另开 PR」→ 补齐交付指向（§29 / §30 / §28）。
    - **`local-dev.md §10.1`**：「长期方案需单独决策」→ 已落地：`with_optional_port` + `PLATFORM_TESTCONTAINERS_*_PORT`，CI 已注入。
    - **配置表**：补 `PLATFORM_ALLOW_SCHEMA_AHEAD`、`PLATFORM_REPLAY_USERNAME/PASSWORD` 两行。
    - **CI 门禁缺口（校对时发现）**：`db-tests` 用固定 `--test` 列表，新增的 `platform_overview_http` / `support_access_http` / `dashboard_http` / `system_check` 与 `statement_timeout_containers` **都没进 CI**（本地绿、门禁不跑）→ 已补进 `.cnb.yml`，并把 §5 的 CI 说明改成与实际一致。
    - **首跑红 → 修复（两次）**：① `statement_timeout_containers` 两个用例都起 MySQL，而 CI 把 MySQL 固定到白名单端口 8080 ⇒ `Bind for 0.0.0.0:8080 failed: port is already allocated`——合并为**一个**用例（一个容器内先 `SHOW TABLES` 再 `SELECT SLEEP(5)`），契约 §32.4 同步改名，本地按 CI 口径复跑 1 passed；② `cargo fmt --check` 命中新用例行宽，`cargo fmt --all` 后复跑。
    - **CI**：PR #150 全部 success（`backend-ci` 3m46s——**首次实跑**新增的 4 个 admin/server suite 与合并后的容器用例；`e2e-ci` 2m57s / `frontend-ci` 47s / `security-ci` 1m20s / `coverage-ci` 44.1s / `docs-ci` 8.4s；`image-build-ci` 按 `ifModify` 跳过），合并 `27a837d`。

57. **发布链路：首次 tag 发布红的根因与修复（2026-10-29，ISSUE #152）**：`v0.1.0` 的 `tag_push` 三条流水线 2 红 1 绿。
    - **红的两条**：`release-amd64`（`cnb-ubr-1k63lj003-001`）与 `release-manifest`（`-003`）。前者失败的 stage 是 `trivy image (blocking)`，后者是 `cnb:await` 等不到 amd64 的 `resolve`。
    - **根因不在 token**：镜像推送本身已成功（同作业前一步 `#37 ... pushing manifest ... done`）；trivy 报 `UNAUTHORIZED: ... action: pull`。`tag_push` 是可信事件，`CNB_TOKEN` 带 `registry-package:rw`（`build-in-env.md`），同一 token 的 `docker login` 也 `Login Succeeded`——拦点在凭据**送达**，不是权限。
    - **机制**：trivy 用 `TRIVY_USERNAME/TRIVY_PASSWORD` 构造 `types.Credential`，但拉取实际走 `DOCKER_CONFIG` 判定的 docker 配置。作业容器里那份 `/root/.docker/config.json` 由 runner 写出，`credsStore` 指向 `docker-credential-desktop.exe` 一类 helper；helper 在容器内不存在 ⇒ trivy 报配置错并**静默丢弃 `auths`** ⇒ 匿名拉取（匿名 token 的 `access` 为空，registry 回 UNAUTHORIZED）。`TRIVY_PASSWORD` 另有一层坑：它按 CSV 解析（`cast.ToStringSlice` → `readAsCSV`），JWT 里一旦出现引号即解析失败、凭据同样被丢。
    - **修复**（`.cnb.yml`）：① `trivy image` 与 `generate SBOM` 两个 stage 都 `export DOCKER_CONFIG=/tmp/trivy-docker-config` + 写 `{"credsStore":"none","auths":{}}` + 先 `docker login`（auths 落在同一份 config），删掉 `TRIVY_USERNAME/TRIVY_PASSWORD`；② `--cache-to` 由 `mode=max` 改为 `mode=min,image-manifest=true,oci-mediatypes=true`（`mode=max` 要把中间阶段导出成 registry 缓存 index，是首次发布的另一个风险点；缓存不参与门禁）；③ 曾新增 `$` 下的 `auto_tag` → `sync-version`（**2026-11-01 已整体移除**，理由见 §5.3 注）：把 `backend/crates/*/Cargo.toml`、`backend/Cargo.lock`、`frontend/package.json` 的版本对齐到 Tag 名（`allowFailure`，推不动就打印命令；`docker-compose.yml` 用 `APP_TAG`，无需改）。
    - **遗留**：~~`auto_tag` 与 `tag_push` 的触发链未验证~~ → **已关闭（2026-11-01）**：确认二者不同事件、手动发版不会触发，`auto_tag/sync-version` 已整体移除（见 §5.3 注），版本对齐走 runbook §4 手工 PR。仍开放：`release-manifest` 的 `cnb:await` 在 amd64 失败时的等待时长未量化（本次 8.6m 后随流水线结束）。
    - **下一步**：重打一个 Tag（如 `v0.1.1`，或删掉 `v0.1.0` 后重推）验证链路：amd64 扫描通过 → arm64 通过 → manifest 合成 → SBOM 产出 → 版本对齐提交。

58. **v5 P2：数据面角色与主备（2026-10-30）**：契约先冻结（#163，`interfaces.md §35`），本批实现。
    - **角色**：`runtime.role` = `all`（缺省）/ `control` / `data`；`role=data` 且 `leadership_enabled=false` 在 `validate()` 直接拒绝启动（否则每个副本都会 bind 3001）。`config/default.yaml` 补 `role: all`。
    - **选主**：数据面锁 `dataaigateway:dataplane`，竞争间隔 `DATA_PLANE_TICK = 5s`（后台写者仍是 30s）；持锁才 bind 3001，丢锁经 `watch` 立即关闭监听（不再等 tick），standby 走 `watch.changed()` 而不是 sleep，接管延迟 ≈ 一个竞争周期。
    - **探针**：`/api/v1/system/check` 末尾新增 `leader` 项（顺序固定）；`all` / `control` 恒通过（detail `role=<role>`），`data` 未持锁 ⇒ 503、detail `standby`。
    - **契约订正**：§35.1 原表写 `data` 只监听 3001 + 15020，但 §35.2/§35.3 又要求 standby 的 `/system/check` 返回 503，而 readiness 探的是 3000 —— 两个条件不可能同时成立。经确认改为：`data` 也绑定 3000，但**只挂探针面**（`/health` + `/system/check`），业务路由仍只在 `all` / `control`（加法，缺省行为不变）。
    - **验证**：`rust:1.94-slim` 容器内 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo check --workspace --all-targets` 全绿；`platform-core` **34 passed**；真 PG16（`TEST_DATABASE_URL`）下 `platform-server --test system_check` **1 passed**（原 2 个场景 + 新 2 个：standby 不监听 3001 且只 `leader` 失败、释放锁后 30s 内接管并翻绿；实测接管约 5s，落在 2 个探针周期内）；`leader::tests::one_session_holds_the_lock_and_handover_works` 1 passed。
    - **反向用例**：① 去掉 `run_mcp_gated` 的 `!leader.is_leader()` 门禁 ⇒ 用例红（`a standby must not listen on the MCP port ... (the lock gate is missing)`）；② 去掉 `validate()` 的 `role=data` 校验 ⇒ `data_role_requires_leadership_enabled` 红。两处恢复后均转绿。
    - **CI**：PR #164 全部 success（`backend-ci` 4m41s——含 `db-tests` 实跑新场景；`e2e-ci` 4m50s / `coverage-ci` 1m20s / `image-build-ci` 5m52s（`config/**` 变更触发）/ `docs-ci` 11.1s；`frontend-ci` / `security-ci` 按 `ifModify` 跳过）。
    - **部署拆分**：见 #59（P2b）。真集群的 `kill -9` 故障注入未执行（用例用「断开持锁会话」模拟，语义等价：咨询锁随会话释放）。

59. **v5 P2b：数据面拆分部署（Helm，2026-10-30）**：缺省形态不变，`dataPlane.enabled=true` 才渲染拆分。
    - **入口**：`PLATFORM_RUNTIME_ROLE=data` 时 entrypoint **不启动 nginx**，直接 `exec platform-server`（tini 仍是 PID 1，信号转发不变）。
    - **配置**：新增 env 覆盖 `PLATFORM_RUNTIME_ROLE`（§7 白名单，`all|control|data`，大小写不敏感；非法值启动即失败，不静默回退 `all`）。
    - **Helm**：`dataPlane.enabled` 渲染 `<fullname>-data` Deployment（2 副本、readiness `/system/check` periodSeconds 5 / failureThreshold 2、liveness 只探 3000——standby 本来不监听 3001）、Service(3001)、独立 NetworkPolicy；控制面自动注入 `role=control`（否则会与数据面形成双写者）；Ingress 增加 `/mcp` → 数据面 Service（更长前缀优先，`/` 规则不变）。
    - **手写 `deploy/k8s` 保持单容器形态**：拆分只走 Helm。原因：拆开要同时改 Deployment(role) + 新增 Service + Ingress 路径，分散在多个文件，只 `apply` 一半就会造出双写者；已在 `deploy/k8s/deployment.yaml` 头部写明。
    - **验证**：`helm lint` 通过；4 种形态（default / hpa / min / `dataPlane.enabled`）经 `kubeconform -strict -kubernetes-version 1.31.0` 共 **38 resources，Valid 38 / Invalid 0 / Errors 0**；默认形态断言「不得出现 data 资源或 `PLATFORM_RUNTIME_ROLE`」；`docker compose config` 与 `docker-compose.dev.yml config` 通过；`cargo fmt --check` / `clippy --workspace --all-targets -D warnings` 通过；`platform-server` config 单测（env 覆盖 + 非法值）1 passed。
    - **反向用例**：把角色解析改成 `unwrap_or_default()`（非法值静默回退 `all`）⇒ 该单测 FAILED；恢复后转绿。
    - **未覆盖**：真集群（`kubectl --dry-run=server` / 实际主备切换 / NetworkPolicy 对探针的影响，见 `deploy/k8s/SMOKE-TEST.md`；**2026-11-04 定稿暂缓**，见 §7 #64）；数据面专属的 PVC（本形态用 emptyDir 承载 `archive_dir` 自检写入，重启即丢，可接受）。

60. **发布链路实跑验证：v0.0.3（2026-10-30）**：手动推 tag 验证 `tag_push` 四段链路（`docs/release-runbook.md`）。
    - **结果**：构建 `cnb-ggd-1k6626eq4` **3/3 pipeline success**（amd64 307.7s / arm64 472.4s / manifest 485.1s）；`v0.0.3` 与 `latest` 指向同一 manifest index `app@sha256:205cab0d6b4a3d3af3811ffe51adced44e0bbfe7b962175dc67f4677c796be32`，内含 `linux/amd64`（`sha256:21d71e04…`）与 `linux/arm64`（`sha256:6b6cdb14…`）两个镜像；SBOM 两份（294239 / 294265 bytes）；v0.0.3 之前的 `latest` 基线为 `sha256:39076e74…`（v0.0.2 amd64）。
    - **发现 1（流程缺陷，已处置 2026-11-01）**：`auto_tag` 是**独立事件**，手动推 tag 不触发——本次只有 3 条 `tag_push` 流水线，没有 `event=auto_tag` 的构建，`sync-version` 根本没跑。**处置：直接移除该作业**（保留 `tag_push` 三段发布链），版本对齐改走 runbook §4 的手工 PR，不再维护一条永不执行的流水线。
    - **发现 2（版本漂移，待决策）**：仓库版本是 `0.1.0`，本次发布却打了 `v0.0.3`（低于仓库版本）；一并存在 `Chart.yaml` `appVersion=0.0.1` 与 `values.image.tag` 为空（缺省取 appVersion）⇒ 不传 `--set image.tag` 的 Helm 安装会拉 `app:0.0.1`。**决策（2026-10-30）：以 v0.0.3 为基线**——仓库版本由 `0.1.0` 对齐到 `0.0.3`（9 个 crate + `Cargo.lock` + `frontend/package.json` + `Chart.yaml appVersion`），此后按 0.0.x 线继续发版。
    - **回滚锚点**：旧 `latest` 的 amd64 digest `sha256:39076e74…`（v0.0.2）；`latest` 已指向 v0.0.3，回指命令见 runbook 第 5 节。

61. **CI 优化批次（2026-11-01）**：详见 §5.3「CI 优化（2026-11-01）」。
    - **实测**：`image-build-ci` 命中来源修正后 265.9s（CACHED=3，`cnb-3eo-1k6bi05og`）；`security-ci` 因 trivy 库命中从 65.3s 降到 **32.3s**；`backend-ci` 热节点 110.7–126.8s，冷节点可达 ~432s —— 冷节点最大单项是**缓存镜像 stage 144s**（拉 GB 级镜像，网络主导），其次 db-tests 96s / container-tests 97s。
    - **已实测（2026-11-01，临时分支 `tmp/verify-pnpm-store`，用完即删）**：pnpm store 跨构建命中成立——冷态 `downloaded 493` 21.2s/20.8s、热态 `reused 493, downloaded 0` 14.7s/16.1s，净省 ~6s；但**卷是节点级**，换节点即回冷（第 3 次运行又全量下载）。
    - **`skipIfModify` 的适用条件（实测修正）**：连推三次（间隔 3–12s）**都没有跳过**——runner 空闲时 Job 在 2–3 秒内即开跑，「源分支已更新」的判定窗口已经过去。该开关只在**排队期**（本仓多作业并行、8C runner，实测常有 5–10 分钟 pending）才生效，属额度保护而非提速手段。
    - **容量（2026-11-01 复核）**：产品库占用由 **99,422,153,780 B（92.6%）降到 31,745,501,591 B（29.6%）**，其中 `DataAIGateway` 28.25 GiB / `dsh` 1.31 GiB；`dockerfile-caches` 的 tag 由 31 降到 8（人工清理）。自动清理作业仍在独立分支 `ci/registry-gc-dockerfile-caches`（**未合并 main**）——删除接口需 `registry-package-delete:rw`，当前身份（含流水线令牌）实测 `errcode 10023`，因此该作业目前只能空转报警，不能真正回收。

62. **补记：v5 P0/P1 已交付但本文档漏记（2026-10-30，PR #160 / #161 / #162）**：契约 `interfaces.md §34` 为**追认冻结**（实现先落地）。三条 PR 合入时 §7 未同步，2026-11-01 核对时发现，补齐如下。
    - **P0 状态版本化（#160）**：迁移 `016_state_version.sql` + 写路径在**同一事务**内 `version + 1`；其它副本每 30s 比对版本（严格变大才 `load_table` 重载），跨副本收敛上界 30s，写请求所在副本仍即时生效（`platform-server/src/state_sync.rs`）。**简化**：NOTIFY 加速未实现（契约 §34.1 只约束 30s 上界，未要求通知）。
    - **P1 后台单一写者（#161，**2026-11-01 修订**）**：`leader.rs` 用 PG 咨询锁 `hashtext('dataaigateway:worker')` 选主，锁绑定专用连接。初版把四个循环全部挂在锁上；后续核对发现其中三个维护的是**进程本地状态**，挂锁会让 standby / follower 永久陈旧（standby 的注册表只在启动时对账一次），已按 §34.2 修订契约：**只有审计保留清理**保持单写者，reconcile / reaper / 联邦刷新改为每副本执行（代码同批落地：`reconcile.rs` / `transactions.rs` / `federation.rs` 去掉 `is_leader()` 门禁，用例见 `platform-server --test per_replica_loops`）。`runtime.leadership_enabled=false` 仍表示「全局副作用由所有副本执行」（单实例 / 排障用，多副本不安全）。
    - **可观测（#162）**：`platform_background_leader{lock}` gauge（获取 / 丢失 / 连接失败时更新）+ `deploy/prometheus/alerts.yaml` 的 `BackgroundWriterMissing`（`sum(...) by (job) == 0` 持续 5m；必须 sum，单副本 follower 属正常）。
    - **门禁**：`platform-storage --test state_version` 与 `platform-server --bin platform-server leader::tests` 都在 `db-tests` 实跑（真 PG16）；契约 §34.5 的两条反向用例（去掉 bump / `try_acquire` 恒真）随实现合入。

63. **多副本支持边界定稿（2026-11-04）**：此前「限流 × N 是正确性缺陷」（`dev-plan-v5` §2 非目标）、README「后台循环随副本各跑一份」（2026-11-01 #185 后已过时）与代码三方口径不一致，本批统一并以文档定稿（**不改代码行为**）。
    - **支持形态**：控制面 `role=control` 可 N 副本（无状态）；数据面 `role=data` 恒为 1 active + 1 standby（PG 咨询锁 `dataaigateway:dataplane`，standby 不监听 3001）；`role=all` 缺省即单实例形态。**生产缺省单副本**——手写 k8s 清单与 Helm 默认都是 `replicas: 1`。
    - **后台循环（按 #185 修订后的实现）**：**只有审计保留清理**是单写者；数据源池对账 / 事务 reaper / 联邦刷新按设计每副本执行，用于本副本进程内状态在 30s 内收敛（幂等）。README §2.4 与 `deploy/helm/.../values.yaml`、`deploy/k8s/deployment.yaml` 头注释的旧描述已同步改正。
    - **限流与配额**：令牌桶在进程内，N 副本 ⇒ 全局实际 QPS ≈ **N × 配置值**，扩缩容重置桶。需要硬全局上限时：保持单副本，或按「目标值 / N」下调 `rate_limit.global_qps`。共享令牌桶（PG / Redis）属 v5 非目标，**未排期**（v6 候选，需另行决策）。
    - **会话事务**：进程内存态，多副本必须保持 `mcp.session_transactions_enabled=false`（§20.5 既有约束，此处一并写明）。
    - **未验证**：控制面 N>1 的实跑（含「限流放大 N 倍」的实测）与真集群扩缩容仍未做；本条是口径定稿，不构成对多副本正确性的承诺。

64. **真集群验证暂缓（2026-11-04，开发环境不支持）**：把「真集群运行时验证」从待办改为**明确暂缓**，避免文档反复暗示「即将执行」。
    - **环境事实**：当前开发环境 `kubectl` / `helm` / `kubeconform` 均不存在，也没有可用集群与 kubeconfig；CI 只有静态校验，无集群目标。因此这一项**不是「没时间跑」，而是「当前跑不了」**。
    - **暂缓范围**（`deploy/k8s/SMOKE-TEST.md` 的全部运行时项）：Pod 调度与 Ready、只读根下卷可用性、NetworkPolicy 与 kubelet 探针、HPA 实际扩缩、`kubectl --dry-run=server`、数据面主备切换（含 `kill -9` 故障注入）。
    - **仍然有效**：静态侧已绿（kubeconform 手写清单 9/9 + chart 四形态 38 个资源、`helm lint`、两种 compose `config`）；主备交接用「断开持锁会话」模拟（咨询锁随会话释放，语义等价）。
    - **恢复条件**：拿到可用集群后按 runbook 执行，结果回填 `SMOKE-TEST.md` 的结果记录表，并把本节改为「已执行」。在此之前任何文档**不得**宣称集群侧已验证。
    - **不阻塞**：M11/M12/v5 收口不受影响；生产缺省单副本（见 #63），集群侧风险由「单副本 + `Recreate`」形态兜底。

65. **数据面假死自动切换（2026-11-04）**：只改部署探针，不改产品代码；目标是「MCP 不响应」也能释放咨询锁、让 standby 接管。
    - **实测差距（改动前）**：`docker kill` leader → standby **4s** 接管；`SIGSTOP`（进程活着但冻结）→ **45s 后仍是 standby**，旧 leader 的 3001 能建连但永不响应（黑洞）。根因是咨询锁绑定 DB 会话，进程不退出 → 会话不断 → 锁不释放。
    - **改动**（`deploy/helm/dataaigateway`，chart 0.1.0 → 0.1.1）：data Deployment 的 liveness 由 `httpGet 3000/health` 改为 **leader 感知的 exec 探针**——先取 `/api/v1/system/check`：`503`（standby）直接判健康，`200`（leader）再要求 `3001/mcp` 在 3s 内给出任何 HTTP 应答（401/400 均可）；超时/拒连即失败。`periodSeconds 5` / `failureThreshold 3` / `terminationGracePeriodSeconds 30 → 10`。
    - **验证**：① 探针四分支逻辑用例——standby(503) PASS、leader+mcp(401) PASS、mcp 拒连 FAIL、mcp 接受但不响应 FAIL；② Docker 端到端（两副本 + 每 5s 执行同一探针的看门狗）：SIGSTOP leader → **t+24s 连续 3 次失败 → 重启 → t+29s standby 接管 3001**；③ `helm lint` 通过，`helm template`（默认 + `dataPlane.enabled=true`）经 kubeconform `-strict`（k8s 1.31）**17 resources Valid / 0 Invalid**。
    - **边界**：只覆盖「进程还在但不应答」；节点失联 / PG 侧会话被长期保留（TCP keepalive 默认数小时）仍可能锁死，需要租约 + `pg_terminate_backend`（未排期）。单副本形态（`dataPlane.enabled=false`）行为不变；真集群未执行（#64）。

66. **并发压测发现并修复 tracing 并发 panic（2026-11-04）**：压测脚本与基线见 `docs/load-test.md`（**本地手册，不进 CI**）。
    - **现象**：`SELECT 1` 2000 请求 / 32 并发 → **8 次 panic、8 条请求挂死到 20s 超时**；1000 请求 / 8 并发 → 12 次 panic。进程不死（`/health` 仍 200），但单条调用永久无响应。
    - **根因**：`tracing-subscriber` 0.3.22/0.3.23 的已知并发回归（tokio-rs/tracing#3567）——`Span::current()` / `clone_span` 在多线程运行时可能克隆一个已被并发关闭的 span，命中 `sharded.rs:317` 的硬断言。本项目 `tracing-subscriber = "0.3"` 被解析到 0.3.23；栈显示由工具出口的 `ColumnMaskRepo::list`（sqlx `in_current_span`）触发。
    - **修复**：`backend/Cargo.toml` 固定 `tracing-subscriber = "=0.3.20"`（该版本无此回归），注释写明原因与解除条件；`Cargo.lock` 同步降级。未改业务代码。
    - **验证**（同一 Docker 环境、同负载）：2000 @ 32 → **2000 ok / 0 panic**（修复前 8 panic）；5000 @ 64 → **0 panic**，p50 24 ms / p99 102 ms；500 万查询 200 @ 16 → 0 panic，p50 733 ms。
    - **边界**：debug 构建 + 单副本 + 同机 PG；真集群与 release 构建未跑（后者建议按同一手册复测）。

67. **MCP 协议兼容 2025-06-18：spike 通过，契约已更新（2026-11-04）**：
    - **背景**：现用 `rust-mcp-sdk` 2.0 只认 `2026-07-28`，无法服务停留在 `2025-06-18` 的客户端。
    - **spike 结论**（`rmcp 3.8.0`，独立 crate，未进主线；报告 `docs/spike-rmcp.md`）：① 认证可挂 axum 中间件，身份经 `Parts.extensions` 进 handler（实测逐请求 tenant 切换生效）；② `2025-06-18` 全链路通过（`initialize` → `mcp-session-id` → `initialized` 202 → `tools/list` → `tools/call`）；③ 3 个既有测试需加头/会话参数，非重写。
    - **两个必须处理的点**：rmcp 对 2026 要求 `MCP-Protocol-Version` 头 + `_meta` **同时存在**（入口需自动补头，否则现网客户端回归）；旧版会话有状态，身份须在会话建立时钉住并拒绝凭据变更。
    - **契约**：`interfaces.md §6.1` 已由「保持 2026-07-28」改为「迁移 rmcp、兼容 2025-06-18」，并写入上述兼容性/安全要求。
    - **下一步（未动码）**：按 §6.1 分三步——引入 rmcp + 补头中间件 + 手写 `ServerHandler`；认证/会话钉租户；测试参数化（2025/2026 双分支）+ 联邦客户端迁移。

68. **rmcp 迁移第 1 期：适配层落地（2026-11-04，未接 3001）**：按 `interfaces.md §6.1` 的决策先做最小改动——新增 `platform-gateway/src/rmcp_server.rs`，把 `McpRouter::list_tools` / `dispatch` 映射到 rmcp `ServerHandler`。
    - **依赖**：workspace 增 `rmcp = 3.8`（`default-features = false`, `features = ["server"]`）；`rust-mcp-sdk` 保持不变。
    - **身份**：`IdentitySource` 从 `RequestContext.extensions`（HTTP `Parts`）取 `TenantContext`，对应 spike 验证的中间件路径（`docs/spike-rmcp.md`）。
    - **范围**：**未接入 3001**，现网传输/认证/联邦零改动；本批只交付适配层 + 单测（工具映射、dispatch 转发）。
    - **验证**：`clippy -p platform-gateway -D warnings` 通过；`platform-gateway --lib` **105 passed**（含新增 2 条）。
    - **下一步**：补头中间件（`MCP-Protocol-Version`）→ 会话钉租户 → 3001 双栈切换 → 3 个传输测试参数化（2025/2026）。

69. **rmcp 第 1 期（续）：补头中间件 + 双版本集成用例（2026-11-04）**：在 #196 的适配层上补齐 HTTP 装配，仍**未接入 3001/3002**。
    - **新增** `platform-gateway/src/rmcp_http.rs`：
      - 认证中间件：`Bearer` → `TenantContext`，写入 request extensions（最外层，未授权不读 body）；
      - 补头中间件：缺 `MCP-Protocol-Version` 时按 `_meta.protocolVersion` 自动补（body 上限 2 MiB）；这是 2026 客户端零回归的关键（rmcp 要求头与 `_meta` 同时存在）。
    - **集成测试** `platform-gateway/tests/rmcp_http.rs`（真 axum 服务 + 临时端口）：① 无 token → 401；② 2026 只带 `_meta`+`Mcp-Method` → 补头后 200 并列出工具；③ 2025-06-18 `initialize`→`initialized`(202)→`tools/list`→`tools/call`，且**同会话换 token 返回新租户**（证明身份逐请求）。
    - **未做**：`platform-server` 的双栈监听；该步要新增监听地址配置（`interfaces.md §7` 冻结段），需先改契约。

70. **rmcp 灰度双栈落地（2026-11-04，role=all）**：`PLATFORM_RMCP_HTTP_ADDR` 设置后，3001 之外再起一个 rmcp 监听；未设置时行为与旧版完全一致。
    - **配置**：`mcp.rmcp_http_addr: Option<String>`（默认 `None`）+ env 覆盖（`interfaces.md §7`）；`role != all` 时 `warn` 并跳过（data 角色需跟数据面锁走，留到下一期）。
    - **鉴权**：复用 `CompositeSdkAuthProvider::resolve_tenant`（JWT + `pk_` 每请求查库），与 3001 同一套身份映射；2025 会话按 §6.1 逐请求取身份。
    - **冒烟**（Docker + 真 PG16，role=all）：3002 无 token → 401；2026 只带 `_meta`（无版本头）→ 补头后列出工具；2025-06-18 `initialize`（回 `2025-06-18` + session）→ `initialized` 202 → `tools/list` 正常；**3001 对 2025 仍 400**（旧 SDK 未被改动）。
    - **验证**：`fmt` / `check` / `clippy -D warnings` 全绿；`cargo test --workspace` **530 passed**；`platform-server` config 单测覆盖「未设=关闭、设了=落配置」；`rmcp_http` 3 条集成用例仍全绿。

71. **rmcp 双栈支持 `role=data`（2026-11-04）**：rmcp 监听改为**跟数据面锁走**，与 3001 同一套门禁。
    - **实现**：`run_rmcp_gated`——`is_leader()` 为真才 bind，`watch` 丢锁即关闭；`role=all` 直连，`control` 跳过（`serves_mcp=false`）。
    - **冒烟**（Docker + 真 PG16，两个 data 副本 + `PLATFORM_RMCP_HTTP_ADDR=0.0.0.0:3002`）：leader 的 3001/3002 均可连（401），standby 两者均未监听（000）；`docker kill` leader 后 **4s** standby 接管 rmcp 3002。
    - **验证**：`cargo check/clippy/fmt` 全绿；`cargo test --workspace` 530 passed（无新增用例，门禁逻辑与 3001 同构）。
    - **下一步**：2025 会话钉租户 → 传输测试参数化 → 切默认并下线旧 SDK。

72. **rmcp 2025 会话钉租户（2026-11-04）**：落实 `interfaces.md §6.1` 第 2 条——同一 `mcp-session-id` 只允许建立时的身份。
    - **实现**：`SessionTenants`（`mcp-session-id` → `TenantContext + Instant`）。`initialize` 响应头生成会话 id 时写入绑定；后续请求比对 `tenant_id` + `role`，不一致 → **403**；>1024 条时清理 1h 未用的条目。
    - **中间件顺序**：认证（最外）→ 会话钉租户 → 补头 → rmcp 服务。
    - **反向用例**（`platform-gateway --test rmcp_http`）：去掉 `session_tenant_pin` 时，同会话换 tenant-b 的 token 返回 **200 + tenant-b**（实测失败）；加回后 **403**，原 token 仍 200。
    - **验证**：`rmcp_http` 3 passed；`cargo test --workspace` 530 passed；`fmt`/`clippy -D warnings` 全绿。

73. **rmcp 适配层能力对账（2026-11-04）**：切默认前的**阻塞项**已识别并记录。
    - **现状**：`RmcpServer` 只实现了 `tools/*`；旧 handler 还提供 `resources/list|templates|read` 与 `prompts/list|get`（5 个方法，`interfaces §12`）。**未补齐前不得切默认**，否则资源与提示词能力回归。
    - **本轮补充**：`platform-gateway --test rmcp_http` 增加 2026 `tools/call` 用例（只带 `_meta`、无版本头），验证补头链路对调用路径同样生效。
    - **下一步（独立一期）**：在 `RmcpServer` 实现上述 5 个方法（映射 `McpCatalog`），加 2025/2026 双版本资源用例；之后再参数化 3 个旧传输测试并切默认。

74. **rmcp 适配层补齐 resources / prompts（2026-11-04）**：切默认前的最后能力缺口已关闭。
    - **实现**（`platform-gateway/src/rmcp_server.rs`，`with_catalog`）：`list_resources` / `list_resource_templates` / `read_resource` / `list_prompts` / `get_prompt` 五个方法，映射现有 `McpCatalog`（资源与提示词语义不变）；`platform-server` 的 rmcp 监听已挂 catalog。
    - **冒烟**（Docker + 真 PG16，3002 = rmcp）：2026 `prompts/list` → `analyze_table`；`resources/list` → `db://rp/schemas`；2025-06-18 会话内同样返回 `analyze_table` 与 `db://rp/schemas`。
    - **验证**：`fmt`/`clippy -D warnings` 全绿；`cargo test --workspace` **532 passed**（新增 catalog 映射用例）；`rmcp_http` 4 passed。
    - **剩余**：3 个旧传输测试参数化 → 默认切 rmcp → 下线旧 SDK 服务端；联邦客户端迁移单独一期。

75. **rmcp 默认切换（2026-11-04）**：`3001` 改由 rmcp 提供，旧 SDK 降为**可选回滚**。
    - **配置**：移除 `mcp.rmcp_http_addr` / `PLATFORM_RMCP_HTTP_ADDR`（未发布）；新增 `mcp.legacy_http_addr` / `PLATFORM_LEGACY_MCP_HTTP_ADDR`（默认关闭）。
    - **装配**：`mcp.http_addr` 走 rmcp——`role=all` 常驻（失败 5s 重试），`role=data` 跟数据面锁；旧 SDK 仅在回滚 env 设置时启动，沿用原有监督与门禁。
    - **冒烟**（Docker + 真 PG16）：3001 的 2026 `tools/list`（不带版本头）→ 正常；3001 的 2025 `initialize` → `2025-06-18` + session，`initialized` 202，`tools/list` / `prompts/list` 正常；3002（旧 SDK）2025 → **400**、2026 正常。
    - **验证**：`fmt`/`check`/`clippy -D warnings` 全绿；`cargo test --workspace` **532 passed**。
    - **剩余**：3 个旧传输测试参数化（现在测的是回滚实现）→ 删除旧 SDK 服务端；联邦客户端迁移单独一期。

76. **默认实现回归覆盖补齐（2026-11-04）**：新增 `platform-gateway/tests/rmcp_resources.rs`——对 **rmcp 默认实现**跑 2025 / 2026 双分支的 `resources/list` / `resources/read` / `prompts/list`（真实 SQLite 数据源 + 真实 catalog）。
    - 旧 `serve_http` 的三个用例（`mcp_http.rs` / `mcp_resources_http.rs` / `mcp_transport.rs`）标注为**回滚实现覆盖**，文件头写明「删除旧 SDK 时一并移除」。
    - **验证**：`rmcp_resources` 2 passed；`cargo test --workspace` 534 passed；`fmt`/`clippy -D warnings` 全绿。

77. **旧 SDK 回滚监听移除（2026-11-04）**：按 §6.1/§7 收口。
    - **删除**：`mcp.legacy_http_addr` / `PLATFORM_LEGACY_MCP_HTTP_ADDR` 与 `platform-server` 的回滚装配；三个旧 `serve_http` 用例（`mcp_http.rs` / `mcp_resources_http.rs` / `mcp_transport.rs`）。
    - **保留（临时）**：`handler.rs` / `transport/{http,stdio}.rs` / `sdk_auth.rs` 已无装配入口，标注 `#[allow(dead_code)]`，随联邦客户端迁移阶段一并删除。
    - **验证**：`fmt`/`check`/`clippy -D warnings` 全绿；`cargo test --workspace` **529 passed**（减少 5 条回滚用例）；默认 3001 仍为 rmcp，`rmcp_http` 4 条 / `rmcp_resources` 2 条全绿。

78. **移除 `rust-mcp-sdk`：联邦客户端迁到 rmcp（2026-11-04）**：完成 #67–#77 的收尾，旧 SDK 依赖整体消失。同批把 #75–#77 与 `interfaces.md §6.1` 的收口日期由 `2026-11-05` 校正为 `2026-11-04`（与提交时间一致）。
    - **联邦客户端**（`platform-gateway/src/federation.rs`）：`ClientRuntime` / `StreamableTransportOptions` → rmcp `StreamableHttpClientTransport` + `serve_client_with_lifecycle`。连接用 `ClientLifecycleMode::Auto`（先探测 `2026-07-28` 的 `server/discover`，失败回退 `2025-06-18` 的 `initialize`）；`auth_header` 由 rmcp 加 `Bearer` 前缀；`reinit_on_expired_session=false` + `call_tool_once` 保持「一次 `tools/call` 只发一次远端请求」；5s 连接预算、请求超时、连接复用与失败即丢弃语义不变。
    - **认证适配**：`sdk_auth.rs` → `middleware/mcp_auth.rs`。`JwtMcpAuth` / `CompositeMcpAuth` 直接产出 `TenantContext` 并实现 `TenantResolver`；JWT 每请求复核身份（§23）、`pk_` 每请求查库（§18.2）与「API key 不代表个人」不变。
    - **删除**：`handler.rs`、`transport/{http,stdio,mod}.rs`、`tests/mcp_http_smoke.rs`、旧 `supervise_mcp` / `serve_mcp_once` / `run_mcp_gated` 与固定重启策略；workspace 依赖 `rust-mcp-sdk` / `rust-mcp-axum` 移除。
    - **顺带修正**：`RmcpServer::call_for` 改为 `CallToolResult::structured`（text + `structuredContent`），与旧 handler 同形——否则联邦按 `structured_content` 取不到结果（本次首跑即红，见下）。
    - **验证**（Docker rust 1.94）：`cargo fmt --all --check` / `cargo check --workspace --all-targets` / `cargo clippy --workspace --all-targets -D warnings` 全绿；`cargo test --workspace` **503 passed / 0 failed / 7 ignored / 52 suites**（较 #77 的 529 减少 26：handler 17、transport 4、smoke 3、旧重启策略 2；认证 5 条随模块重写保留并新增 1 条 trait 路径用例）；`platform-gateway --test federation` **9/9**（`refreshes_merges_and_forwards_to_external_target`、`call_timeout_is_not_retried`、跨租户 404、不可达降级、超大结果报错、删除即时生效）。**真 PG16 冒烟**（Docker + `platform-server`）：健康检查 200；登录取 JWT；3001 无 token **401**；2026 `tools/list` 正常返回；2025-06-18 `initialize` 回 `2025-06-18` + `mcp-session-id`，`initialized` **202**，同会话 `tools/list` 正常（首次漏带 `Accept: text/event-stream` 得 406，补头后 202——是 curl 调用缺头，非服务端缺陷）。**首跑失败 → 根因 → 修复**：联邦两例 `expected "ds-a_echo", got Null`，根因是新上游 `call_for` 只回 text；改回 `structured` 后 9/9 转绿。
    - **未验证**：真集群 / 多副本下的联邦刷新（本机无集群，见 #64）；前端无改动。

79. **MCP Agent Skill 生成与复制（2026-11-04，前端）**：`/mcp-debug` 新增「Agent Skill（复制安装）」卡片。
    - **内容**：`frontend/src/assets/mcp-skill.md`（标准 Skill：YAML frontmatter + 连接 / 协议 / 工具 / 资源提示词 / 使用规则 / 示例 / 安装）；运行时把 `__MCP_URL__` 替换为页面上的 MCP 地址，复制后可直接粘贴到 Agent 的 Skill 管理页。
    - **边界**：复用页面上方「MCP 地址」输入（默认 `localhost:3001`），纯前端生成，不新增端点、不改契约。
    - **顺带订正**：同页「协议版本要求」文案仍写「仅支持 2026-07-28」，与 #75–#78 的实现不符；改为「2024-11-05 … 2026-07-28 自动协商 + 2025 会话凭据钉住」。
    - **验证**：`pnpm --dir frontend verify`（format / lint / stylelint / type-check / build）全绿；构建产物 `dist/assets/mcp-debug-*.js` 含 `name: dataaigateway-mcp` 与 `__MCP_URL__` 占位符（运行时替换）；`e2e/12-debug.spec.ts` 增加 Skill 文本（frontmatter、地址、`Authorization: Bearer`）与复制按钮断言。
    - **未验证**：本地未起完整栈，Playwright 用例由 `e2e-ci` 实跑（本地按 `hasStack` 跳过）。

80. **Web 端 UI 设计打磨（2026-11-04，前端；skill `ui-ux-pro-max`）**：按「可访问性 > 交互 > 响应式 > 排版」顺序做设计系统级修正，不加依赖、不换框架（§16.3）。
    - **响应式**：`a-layout-sider` 增加 `breakpoint="lg"` 与 64px 收起宽度；16 个页面在 **390px** 视口全部 `scrollWidth == 390`（修复前：仪表盘 491、审计 600、资源 414、API Key 395）；筛选栏换行、`RangePicker` `max-width`、资源 / 提示词两栏改 `xs=24`、窄屏顶栏隐藏用户名。
    - **层次与密度**：`PageContainer` 改为透明画布；列表页、设置、数据源详情、MCP 工具页补 `surface-card`，消除「卡中卡」；标题 20px + 副标题槽位；内容留白 24 / 16 / 12 随断点收敛；顶栏吸顶（56px、半透明模糊）；侧栏加品牌 mark。
    - **排版与数据**：显式中文字体栈（原 `body` 计算值为 generic `sans-serif`）；表格 / 统计值 `tabular-nums`；说明文字 45% → 55%，实测 **4.74:1**（WCAG AA）。
    - **可访问性 / 动效**：`prefers-reduced-motion` 关闭动画；链接与自定义可聚焦元素补焦点环；登录页 `autofocus` + 品牌区三条能力（纯 CSS，无图片）。
    - **顺带修复**：外部 MCP 目标删除改为「先本地移除再回源」（`16-mcp-external` 在本机重复跑曾 1/3 假红；改后 **12/12** 通过）。
    - **验证**：`pnpm --dir frontend verify` 全绿；本地真栈全量 e2e **41 passed / 8 skipped / 0 failed**；Playwright 实测：390px 全页面无横向溢出、暗色 `body #0b0b0c` / 顶栏 `rgba(20,20,20,.86)`、KPI 标题对比度 4.74:1。
    - **未验证**：真集群 / 多副本下的视觉与响应式（本机单实例）；Safari / Firefox 实机未跑（chromium 实测）。

81. **单屏布局与长内容收纳（2026-11-04，前端；skills `ui-ux-pro-max` / `design-critique` / `design-system`）**：先固定外壳，再收数据面，最后处理长文本。
    - **外壳**：`BasicLayout` 改 `height:100vh; overflow:hidden`，内容区独立滚动；侧栏 `height:100vh`、菜单区 `overflow:auto`。实测内容区滚到 400px 时，侧栏与顶栏 `top` 仍为 0、`window.scrollY=0`。
    - **表格**：`AppListPage` 的 `a-table` 增加 `scroll.y = max(240px, calc(100vh - 356px))`，表头固定、分页器始终可见，列表页不再整页滚到底。
    - **长内容**：`.snippet/.result/.params` 限制 `min(42vh, 420px)` 块内滚动；资源 / 模板列表、工具分组、健康列表各自封顶；Agent Skill 全文移入弹窗（卡片只留「复制 / 查看」），协议说明压成两行。
    - **仪表盘**：趋势图与 Top 工具并排（`lg=16/8`），图表 260px，Top 工具 / 最近事件各 5 行。
    - **实测**（1440×900）：文档高度恒 900；12 个页面中 8 个内容区正好一屏，其余 4 个仅溢出 23–99px（内容区滚动，侧栏不动）。390×844：文档恒 844、无横向溢出。
    - **验证**：`pnpm --dir frontend verify` 全绿；本地真栈 e2e **41 passed / 8 skipped / 0 failed**（含更新后的 `12-debug` 弹窗断言）。
    - **未验证**：Safari / Firefox（chromium 实测）；超长表在 1080p 以下小屏的观感。

82. **CI：仅改 `.cnb.yml` 时跳过重作业（2026-11-04）**：
    - **触发面**：从 `backend-ci` / `frontend-ci` / `e2e-ci` / `security-ci` / `image-build-ci` 的 `ifModify` 移除 `.cnb.yml`；`.cnb.yml` 与代码同时改动时，对应重作业仍照常运行。
    - **新增轻量门禁** `cnb-config-ci`（仅 `.cnb.yml` 触发，debian trixie + `python3-yaml`，约 30s）：校验 `main.pull_request` / `$.tag_push` 结构，并对**全部 stage 的 `script`** 执行 `bash -n`。
    - **效果**：配置-only PR 从「backend 6–10m + e2e 3m + 镜像 30s + security」降为单个 ~30s 作业（同时改文档时再加 docs-ci）；代价是配置改动不再跑镜像构建，由语法门禁 + 下次 tag 发布兜底。
    - **验证**：当前 `.cnb.yml` → `cnb.yml OK: 37 stage scripts parsed`，exit **0**；反例（坏 YAML / 坏 shell）均 exit **1**（同一 `debian:trixie-slim` 容器实跑）。
    - **实测（本 PR，#215）**：PR 流水线只跑 `docs-ci`（39s，改文档）与 `cnb-config-ci`（46.8s）；`backend-ci` / `frontend-ci` / `e2e-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 全部 **skipped**——确认 CNB 使用 PR 自身配置。**未验证**：tag 发布链路（下次打 tag）。

83. **部署：数据库密码改为可配置（2026-11-04）**：修复「按 `.env` 改数据库密码后仍 `password authentication failed for user "postgres"`」。
    - **根因**：`docker-compose.yml` / `docker-compose.dev.yml` 把 `DATABASE_URL=postgres://postgres:postgres@db…` 与 `POSTGRES_PASSWORD=postgres` **写死**；`env_file: .env` 注入的变量会被同一服务的 `environment` 覆盖，用户改 `.env` 不生效。
    - **修复**：`DATABASE_URL=${DATABASE_URL:-postgres://postgres:${POSTGRES_PASSWORD:-postgres}@db:5432/platform}`，db 服务 `POSTGRES_PASSWORD=${POSTGRES_PASSWORD:-postgres}`——一个变量驱动两侧；外部 PostgreSQL 直接设 `DATABASE_URL` 覆盖。
    - **文档**：`.env.example` 增加数据库段（已有数据卷需 `ALTER USER` 或删卷、URL 编码、`$` 写成 `$$`）；README 快速开始补充说明。
    - **验证（本机 compose + v0.0.4 镜像）**：`POSTGRES_PASSWORD=DataAI-db-test` 起栈 → app **healthy / `/api/v1/health` 200**；TCP 用旧密码 `postgres` **失败**（复现用户报错）、新密码 `select 1` 成功；`docker compose config` 三种情况（默认 / 自定义密码 / `DATABASE_URL` 覆盖）输出符合预期；测试栈已 `down -v` 清理。
    - **未验证**：外部 PostgreSQL 实连（走同一 `DATABASE_URL` 覆盖路径，未单独起外部库）；已有数据卷升级后的改密流程按 PostgreSQL 官方镜像语义（env 仅首次初始化生效）。

84. **nginx 非 root 启动告警清理（2026-11-04）**：部署日志出现 `the "user" directive makes sense only if the master process runs with super-user privileges, ignored in /etc/nginx/nginx.conf:1`。
    - **原因**：Debian 的 `nginx.conf` 首行是 `user www-data;`；镜像以 UID 10001 运行，master 无权限切换 worker 用户，nginx 打 warn 后忽略，**不影响功能**。
    - **修复**：`deploy/Dockerfile.allinone` 构建时同时删除 `pid` 与 `user` 指令（`pid` 原本就删，`user` 为本次新增），worker 仍以 10001 运行。
    - **验证**：用 `v0.0.4` 镜像以 `-u 10001:10001` 执行 `nginx -t`：修前出现该 warn；删除 `user` 行后 warn 消失、配置语法 `syntax is ok`（`nginx -t` 单独跑缺 `/tmp/nginx` 目录会报 mkdir，entrypoint 启动时会创建，与本次无关）。
    - **生效条件**：需下一次镜像发布；旧镜像继续打印该 warn，无功能影响。

85. **MCP 入口 Host 白名单（2026-11-04，契约 #218 + 本 PR）**：修复自定义域名 / 反向代理访问 MCP 返回 **403**（令牌正确）。
    - **根因**：rmcp `StreamableHttpServerConfig.allowed_hosts` 默认仅 `localhost/127.0.0.1/::1`，其它 `Host` 一律 403（DNS-rebinding 防护），**与令牌无关**。
    - **实现**：`McpConfig.allowed_hosts`（serde 默认 loopback）+ env `PLATFORM_MCP_ALLOWED_HOSTS`（逗号分隔，空白/空值视为未设置）；`rmcp_http::build_router` 传给 `with_allowed_hosts`。
    - **反向用例**：`rmcp_http --test` 新增 `host_header_must_be_in_allowlist`——默认白名单 + `Host: ai.scduan.com` → **403**；把该 Host 加入白名单后同一请求 → **200**。
    - **验证**：`fmt` / `check --workspace --all-targets` / `clippy -D warnings` 全绿；`rmcp_http` **5/5**、`rmcp_resources` **2/2**、`platform-server --bins` **4/4**（含 env 解析用例）；`cargo test --workspace` **504 passed / 0 failed / 7 ignored**。
    - **文档**：README（env 表 + 快速开始）、`.env.example`、`config/default.yaml` 注释、`nginx.allinone.conf` 说明（透传 `$host` 的前提）。
    - **生效条件**：需下一次镜像发布；当前 `v0.0.4` 可先用上游反代把 `Host` 改写为 `127.0.0.1` 临时绕过。

86. **基础镜像 apt 安全更新须显式升级（2026-11-05，PR #220 已合入 `main`）**：`v0.0.5` tag 发布 `cnb-d1o-1k6l5g1bg` 红在 `release-amd64` 的 `trivy image (blocking)`——2 个 HIGH（`CVE-2026-109518`，`apt` / `libapt-pkg7.0` `3.0.3 → 3.0.4`）；`release-manifest` 的 `await amd64` 是级联死锁（`Deadlock detected: key "built-amd64" cannot be resolved`），非独立故障，修好 amd64 即恢复。
    - **持久约束**：官方 `debian:trixie-slim` 按 `trixie/main` **快照**构建，只含 main 中的包版本；Debian 安全修复先进 `trixie-security`，要等官方镜像下次重建才会进基础层。实测原 pin `62bd423a…`（2026-10-20）与当时最新 `f6b08b09…`（2026-10-27）内 apt **均为 3.0.3**——故「只刷新 digest」修不了；trivy `--ignore-unfixed` 只拦「上游已有修复版本却没升」，此 CVE 有 3.0.4 就必然判红。今后同类 CVE 同理，不能只靠重 pin digest。
    - **修复**（`deploy/Dockerfile.allinone` 运行阶段）：① 基础镜像 digest `62bd423a…` → `f6b08b09…`；② 同一 `RUN` 内加 `apt-get install -y --only-upgrade apt libapt-pkg7.0`，显式从 `trixie-security` 升到 3.0.4。已随 **PR #220** 合入 `main`（`3ad1606`）。
    - **反向用例**（CI 同款 `aquasec/trivy@sha256:91c3a842…` 0.60 + 同参数 `--severity HIGH,CRITICAL --ignore-unfixed --ignorefile --exit-code 1`）：去掉改动（旧 digest + 删掉升级行）→ **exit 1 / 2 HIGH**，报告与失败构建完全一致；本次改动 → **exit 0 / 0 漏洞**。
    - **验证**：完整 `docker build -f deploy/Dockerfile.allinone` 2m51s 成功；镜像内 `apt 3.0.4`；真实制品镜像 trivy **exit 0 / 0 漏洞**（debian 13.7，127 包）；非 root `nginx -t` 通过；两份 `docker compose config -q` 通过；PR #220 CI 全绿（`security-ci` 58.7s / `image-build-ci` 1m14s，其余按 `ifModify` skipped）。
    - **未验证**：arm64 原生构建与扫描（按 `docs/progress.md §5.3` 注，amd64 runner 无 QEMU 不扫 arm64，属既有设计，非本次引入）。
    - **生效条件**：需下一次 tag 发布；已失败的 `v0.0.5` 发布不会自愈，需在 `main` 上重新打 tag 触发发布。

87. **数据源标签（2026-11-06，§36）**：`datasources.tags TEXT[]` + `tenant_tags` 登记表；写数据源时在同一事务自动登记未知标签；列表 `?tags=a,b` 为 **AND**（`@>`）；`/api/v1/tags` 提供列表 / 改名（全租户级联）/ 删除（引用中 409，`force=true` 级联解绑）。
    - 迁移 `017_datasource_tags.sql`；`change_snapshot` 增加 `tags`（§22.7），回滚按 `before.tags` 恢复。
    - 前端：数据源抽屉标签输入（可选已有标签）、列表标签列与多选筛选、设置页「标签管理」（改名 / 删除，删除前显示引用数）。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **320 passed / 0 failed**；真 PG16 `platform-storage --test repos` **28 passed**（新增 `datasource_tags_filter_and_registry_rename_delete`）。**反向**：把 `tags @>` 改成 `tags &&` ⇒ 该用例 FAILED（left 2 / right 1），恢复后转绿。`pnpm --dir frontend verify` 全绿。
    - **未验证**：e2e 未实跑（本地无完整栈）；多副本下并发改名冲突未压测（409/唯一约束兜底）。

88. **API Key 编辑 / 轮换 / 过期（2026-11-06，§38）**：新增 `PATCH /api/v1/api-keys/{id}`（名称 / 角色 / 数据源范围 / 过期时间，**不动 `key_hash`**）与 `POST /api/v1/api-keys/{id}/rotate`（原子换 hash，旧明文下一请求即 401，无宽限期）；`api_keys.expires_at` 可空，NULL = 永不过期，过期与吊销同口径 401。
    - 迁移 `018_api_key_expiry.sql`；`ApiKeyView` 增加 `expires_at`；CLI 增加 `api-key rotate`；前端列表增加「过期时间」列、编辑弹窗（日期时间选择）与轮换二次确认 + 一次性展示新明文。前端把已随 antd 安装的 `dayjs` 提升为直接依赖（类型解析需要）。
    - **验证**：`cargo fmt --all --check` / `clippy -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **321 passed**；真 PG16 `repos` **29 passed**（新增 `api_key_expiry_rotation_and_metadata_patch`）。**反向**：去掉 `verify` 的过期条件 ⇒ 该用例 FAILED（`expired keys must not verify`），恢复后转绿；轮换不换 hash 的路径由「旧明文 verify 必须为 None」断言覆盖。`pnpm --dir frontend verify` 全绿。
    - **未验证**：HTTP 层 PATCH / rotate 未加独立用例（核心语义由存储层真 PG 用例覆盖）；真集群未跑。

89. **全局时区（2026-11-06，§39）**：新增 `platform.timezone`（IANA，缺省 `UTC`）与 `PLATFORM_TIMEZONE`；启动时解析失败即失败，不回退。`platform-core::time` 成为唯一时区来源：配额日键与 `reset_at`、用量 / 仪表盘自然日、审计保留 cutoff、归档与备份文件名、前端 8 处时间列全部跟随。
    - 无 schema 变更；`tool_usage_daily` 历史行不回溯，切换点按升级说明解释。
    - 前端新增 `utils/date.ts`（`formatDateTime` / `todayInZone` / `zonedDayStartIso`），仪表盘下钻改用配置时区；`GET /api/v1/auth/userinfo` 增加 `timezone`。
    - **验证**：`cargo fmt --all --check` / `clippy -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **324 passed**（新增 `time` 3 条）；真 PG16 `repos` **29 passed**；`pnpm --dir frontend verify` 全绿。**反向**：把 `start_of_day` 退回 UTC 零点 ⇒ `day_boundary_follows_the_configured_zone` FAILED，恢复后 3/3 通过。
    - **未验证**：DST 的 23/25 小时日未用真实数据回归；切换时区当天的用量桶重叠未压测；审计 / 看板 e2e 未实跑。

90. **列脱敏策略集与绑定（2026-11-06，§37）**：新增 `mask_policies` / `mask_policy_rules` 与 `datasources.mask_policy_id`；策略是**引用**，改规则下一次调用即生效；生效集合 = 策略规则 ∪ 本地 `column_masks`，同名**本地优先**。API：`/api/v1/mask-policies` CRUD（被绑定删除 409）、`GET/PUT /api/v1/datasources/{id}/mask-policy`。
    - 迁移 `019_mask_policies.sql`；`ColumnMaskRepo::effective_list` 单条 UNION（策略 prio 0 / 本地 prio 1），gateway `DbMaskProvider` 改读它，执行点不变。
    - 前端：设置页「脱敏策略」CRUD（名称 + 列规则）；数据源「列脱敏」抽屉增加绑定下拉、继承规则展示与「覆盖策略」标记。
    - **验证**：`cargo fmt --all --check` / `clippy -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **324 passed**；真 PG16 `repos` **30 passed**（新增 `mask_policy_binding_merge_and_delete_guard`，干净库实跑）。**反向**：把策略 JOIN 改成恒假 ⇒ 该用例 FAILED（left 0 / right 2），恢复后转绿。`pnpm --dir frontend verify` 全绿。
    - **未验证**：HTTP 层策略 CRUD 未加独立用例（存储层覆盖合并 / 绑定 / 删除守卫）；e2e 未加（本地无完整栈）。


91. **0.0.7 回归反馈修复（2026-11-06，随 0.0.8 发布）**：按客户回归报告修三项。
    - **F-01**：显式非法 schema 由「空数组 / 空结构」改为 `BadRequest: missing_schema`；三方言的 `list_tables` / `describe_table` / `sample_data` 统一按**解析后的 schema** 查 catalog（契约 §8.3 #8 v2）。
    - **F-02**：`gateway_status.build_version` 由 `env!("CARGO_PKG_VERSION")`（一直停在 0.0.3）改为 `platform_core::BUILD_VERSION`（优先 `PLATFORM_BUILD_VERSION`，否则 crate 版本）；9 个 crate、`Cargo.lock`、`frontend/package.json`、Helm `appVersion` 对齐 **0.0.8**，runbook 增加发布后核对步骤。
    - **F-03**：游标与查询不匹配的文案改为 `cursor does not match the query; resend the original request`（`search_schema_page` 不再被称作 sql）；Skill 升到 **1.1.1**，e2e 断言同步。
    - **验证**：`cargo fmt --check` / `clippy -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace --lib` **326 passed**（新增显式 schema 与游标文案两条）。**反向**：把 schema 存在性判断改为 `if false && …` ⇒ `sqlite_missing_explicit_schema_is_reported` FAILED，恢复后转绿。
    - **未验证**：F-05（429 / `Retry-After`）仍缺可控配额环境实测；PG / MySQL 的显式非法 schema 只有 SQLite 单测，容器用例未补。

92. **429 两面端到端测试（2026-11-06，T-01）**：新增真实 MCP HTTP 用例（`LimitedBackend` → JSON-RPC `code=-32000` + `data.retry_after_secs`），以及 REST/MCP 载荷一致性用例（RateLimited / QuotaExceeded 逐字段相等，REST 断言 `Retry-After` 头）。
    - **验证**：`cargo test -p platform-gateway --test rmcp_http` 6 passed；`cargo test -p platform-admin response::tests` 8 passed；clippy 全绿。**反向**：把 `rmcp_server` 的 `Some(data) => Err(McpError…)` 改为返回文本结果 ⇒ 新用例 FAILED。
93. **API Key PATCH / rotate / 过期 HTTP 覆盖（2026-11-06，T-04）**：真 PG16 下新增 4 组用例：PATCH 元数据且不轮换明文、跨租户 404 与角色上限 403、rotate 旧明文失效/新明文可用、create/patch 过去过期时间 400；`tests/support` 增加 `patch_json`。
    - **验证**：`cargo test -p platform-admin --test api_keys_http -- --test-threads=1` **12 passed**；clippy 全绿。**反向**：删掉 PATCH 的 `ensure_role_ceiling` ⇒ 对应用例 FAILED。

94. **v0.0.8 发布（2026-11-06）**：tag `v0.0.8` → `3c7ab1d`（含 #250–#252：显式非法 schema、`build_version`、游标文案）。发布流水线成功；客户 0.0.8 复测 **6/6 通过**（`build_version=0.0.8`，TC-11 三条路径均返回 `missing_schema`）。客户报告 TC-09 仍为旧文案，镜像内已是 `cursor does not match the query`，待其重跑确认。
95. **PG / MySQL 显式非法 schema 容器用例（2026-11-06，T-03）**：在既有 `describe_table_containers.rs` 两个真实容器用例中补 3 条断言（`list_tables` / `describe_table` / `sample_data`，显式 `schema=nope` → `missing_schema`）。
    - **验证**：`cargo test -p platform-datasource --test describe_table_containers -- --ignored --test-threads=1` **2 passed**（PG + MySQL）；clippy 全绿。**反向**：把 9 处存在性判断改为 `if false && …` ⇒ 两个用例均 FAILED（`unwrap_err` 得到 `[]`）。

96. **新功能 e2e（2026-11-06，T-02）**：新增 3 条真实栈用例（54 tests 全量通过）：
    - 标签：两个带标签数据源 → 列表展示 → 多标签 **AND** 筛选 → 设置页改名后列表同步；
    - 令牌：创建 → PATCH 改名 → rotate 新明文出现且不同于旧值；创建时间列不再输出原始 ISO；
    - 脱敏：设置页建策略（email/全掩码）→ 数据源绑定 → 继承规则可见 → 本地同名列出现「覆盖策略」。
    - 顺带给数据源列表搜索按钮加 `ds-search` testid（原 `getByRole` 在 CI 上无法命中）。
    - **验证**：`playwright test --list` 54 tests；CI `e2e-ci` **success [2m38s]**。首跑经历三次修正（Escape 关抽屉、筛选需点搜索、按钮 testid），最终全绿。

97. **特权写 / 会话事务环境变量覆盖（2026-11-06，§7）**：新增 `PLATFORM_MCP_PRIVILEGED_WRITE_ENABLED` 与 `PLATFORM_MCP_SESSION_TRANSACTIONS_ENABLED`；`1`/`true` 开、`0`/`false` 关（大小写不敏感），空值不改，**其他值启动失败**。缺省仍 `false`，§20 四道门其余条件不变。
    - **验证**：`cargo test -p platform-server --bins config::tests` 1 passed；clippy 全绿；`docker compose config` 实测两个变量经 `env_file` 注入。**反向**：删掉 `apply_bool` 调用 ⇒ 非法值用例 FAILED。

98. **`gateway_status` 信息泄露修复（2026-11-06，安全）**：数据源级 Key 的 `datasource_total` / `tool_denied` 不再统计租户内不可见资源；新增 `scope`（`key` / `tenant`）；`scope=key` 且绑定 id 全部失效 → `datasource_not_found`。契约 §8.5 v2，Skill 1.1.2。
    - **验证**：`cargo test --workspace --lib` **329 passed**；`status_counts_are_scoped_to_the_key` 覆盖 key 作用域 / tenant 作用域 / 失效绑定三场景。**反向**：把 `ids` 改回 `tenant_ids` ⇒ 该用例 FAILED。clippy、`pnpm verify`、CI e2e（2m34s）全绿。
    - **未验证**：线上客户 Key 复测需等包含本修复的镜像（0.0.9）。

99. **页面发布按钮 + 版本自动同步（2026-11-06）**：`.cnb/web_trigger.yml` 增加「发布新版本」按钮（master 可见，输入版本号）；`web_trigger_release` 自动对齐 9 个 crate / `Cargo.lock` / `frontend/package.json` / Helm `appVersion` 并开 `chore(release): vX` PR；合并后 `pull_request.merged` 读取 crate 版本并自动创建 tag；tag 构建通过 `--build-arg PLATFORM_BUILD_VERSION` 注入版本。
    - **验证**：`sh -n` 两个脚本；PyYAML 解析 `.cnb.yml`（main 事件含 `web_trigger_release` / `pull_request.merged`）与 `.cnb/web_trigger.yml`；在临时 worktree `DRY_RUN=1` 跑 `release-prepare.sh 9.9.9`，12 个文件按预期变更；`release-tag.sh` 对 release / 非 release 标题分别 dry-run 通过。
    - **未验证**：真实按钮点击、自动建 PR、合并后自动打 tag 与 tag 构建注入，需合并后首次发版演练。

100. **发布 PR 的 CI 降载（2026-11-06）**：发布 PR 通过 `ifModify` 排除版本文件，跳过 `frontend-ci` / `e2e-ci` / `coverage-ci`；`backend-ci` 首个 stage 写 `.release-skip`，后续 8 个重阶段以 stage 级 `if` 跳过（job 壳秒退）；`security-ci` 保留依赖审计；另跑 `release-ci`（版本一致性 + `cargo metadata --locked --no-deps`）。
    - **实测结论**：Job 级 `if` 在本仓 CNB 版本上不生效（`CNB_PULL_REQUEST_TITLE` / diff 均取不到，作业照跑），因此回滚为 `ifModify` 排除法；最终 frontend/e2e/coverage 由 `ifModify` 排除，backend 由 stage 标记秒退，security 保留依赖审计。
    - **验证**：`release-check.sh` 在 `rust:1.94-slim` 输出 `release versions OK: 0.0.8`；临时 PR #277（版本-only，标题 `chore(release): v9.9.9`）实测 **backend-ci 15.2s / release-ci 4.2s / security-ci 27.3s**，frontend/e2e/coverage **skipped**；`sh -n` / PyYAML 通过。
    - **未验证**：无（发布 PR 路径已实测）；`security-ci` 的 27s 为依赖审计保留。
    - **经验沉淀**：`docs/ci-playbook.md`（条件机制、发布链、排查命令、踩坑清单）。

101. **云 CI 停用，PR 改本地验证（2026-11-09）**：CNB 配额耗尽，`.cnb.yml` 的 `main.pull_request` 9 条流水线整段注释，PR 不再触发云 CI；`pull_request.merged` 自动打 tag、`$.tag_push` 发布、`web_trigger_release` 按钮不变。开发流程改为按 `docs/ci-local-verification.md` 在本地执行验证矩阵，PR body 的「验证」小节作为合并证据；停用期流程见 `team-collaboration §10.5` 与 `ci-playbook §3.1`。
    - **本地已验证（2026-11-09）**：YAML 解析（`main.pull_request` 已移除、`tag_push` 保留）+ 14 个 stage script `bash -n`；`sh -n deploy/ci/*.sh`（4 个）；docs sanity；`git diff --check`；两份 compose `config`（补 `JWT_SECRET` / `MASTER_KEY` 占位值后通过）。详见 `docs/ci-local-verification.md §3`。
    - **未执行**：cargo / 前端 / e2e / 真 PG（本次仅配置与文档，原 `ifModify` 不触发；本地无 Rust 工具链）。
    - **恢复条件**：配额恢复后取消注释，回改本项与 §10.5 / ci-playbook §3.1，并用普通代码 PR 复验。

102. **删除路径数据清理（2026-11-09，阶段 1）**：`TenantRepo::delete_if_empty` 判空新增 `mask_policies` / `admin_changes`，删除租户前清理派生 `column_masks`（`tenant_tags` 由 FK 级联）；`TenantRepo::delete_cascade` 按 §5.4.1 扩展顺序新增 4 张表与 `deleted` 计数；`DataSourceRepo::delete_cascade` 的删除语句补 `tenant_id` 条件并清理该源 `column_masks`；迁移 `020_data_cleanup.sql` 一次性删除孤儿掩码。契约见 `interfaces.md §5.4.2 / §16.1`。
    - **本地验证（云 CI 停用期）**：`cargo fmt --all --check`、`clippy --workspace --all-targets -- -D warnings`、`check --workspace --all-targets` 通过；`cargo test --workspace` 全绿；真 PG16（`TEST_DATABASE_URL`）`platform-storage --test repos` **31/31**、`platform-admin --test tenant_api` **11/11**；`--test-threads=1` 规避 §7 #15 的已知 flaky。
    - **反向验证**：临时删除 `mask_policies` 判空行后 `tenant_delete_empty_channel_cleans_derived_rows_but_blocks_on_owned_data` FAILED（空租户被误删）；恢复后通过。
    - **未执行**：前端 / e2e / 镜像（本次无对应改动）。

103. **开发流程：本地 CI 全绿后开 PR 并自动合并（2026-11-09）**：云 CI 停用期明确：先按 `docs/ci-local-verification.md` 跑本地矩阵，**全绿后才创建 PR**；PR 创建并确认 `mergeable` 后由提交方**自动合并**，不再等待额外确认；合并后回填 progress 或 PR body。规则已写入 `CODEBUDDY.md §2`、`team-collaboration §10.5`、`ci-local-verification §5`。

104. **`search_schema` / `search_schema_page` 分页修正（2026-11-09，阶段 2）**：PG / MySQL 查询去掉 `LIMIT 1001`，先按 `allowed_schemas` 过滤、去重，再分页；`truncated` 统一为「本页之后仍有匹配」；旧 `search_schema` 维持契约规定的 200 条上限。SQLite 同步 `truncated` 语义。新增真 PG16 容器回归：`aaa_hidden` 下 1100 列宽表排在 `public` 之前，断言可见的 `needle_target` 不被挤掉，且 offset 1000 仍能取到 100 行。
    - **验证**：`cargo fmt --all --check`、`clippy --workspace --all-targets -- -D warnings`、`check --workspace --all-targets` 通过；`cargo test --workspace` 全绿；真容器 `platform-datasource --test containers -- --ignored` **2/2**（PG / MySQL）。
    - **反向验证**：临时恢复 PG `LIMIT 1001` 后用例在「visible match starved by hidden schema rows」FAILED；恢复后 2/2 通过。
    - **未执行**：前端 / e2e / 镜像（本次无对应改动）。

105. **数据源创建 id 冲突语义（2026-11-09，阶段 4）**：`POST /api/v1/datasources` 命中其它租户已占用的 id 从 **403** 改为 **409**（固定 message `datasource id is already in use`）；新增 `DataSourceRepo::insert_new`（`ON CONFLICT (id) DO NOTHING`），防止预检查后的并发创建把行改到调用者租户；同租户同 id 保持既有 upsert。契约见 `interfaces.md §40`。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` 全绿；真 PG16 `platform-storage --test repos` **32/32**、`platform-admin --test datasource_http` **1/1**。
    - **反向验证**：临时删除跨租户预检查 ⇒ `cross_tenant_datasource_id_is_409_without_takeover` FAILED（返回 200 且 `tenant_id` 变为调用者）；恢复后通过。
    - **未执行**：前端 / e2e / 镜像（本次无对应改动）。

106. **B2-01 `inspect_metadata`（2026-11-09）**：新增第 8 个只读工具 `<ds>_inspect_metadata`，契约见 `interfaces.md §41`；三方言复用 `list_tables` + `describe_table` 聚合列 / 主键 / 索引 / 外键，按 `schema, table` 排序并用 keyset 游标分页（limit 1..200，tables ≤50，未知表跳过）。工具接入 `BASE_TOOLS`、策略 / 输出 schema、前端工具清单与 Skill；`gateway_status.tool_total` 同步为 8。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` 全绿；真 PG16 + MySQL 容器 `platform-datasource --test containers -- --ignored` **2/2**；前端 `pnpm --dir frontend verify` 全绿（format/lint/stylelint/type-check/build）。
    - **反向验证**：受限数据源 `inspect_metadata(Some("secret"))` 必须 `Forbidden`；去掉白名单检查 ⇒ 隐藏 schema 元数据会返回，用例变红。
    - **未执行**：e2e / 镜像（本次无对应改动）。

107. **B2-02 批量 `sample_tables`（2026-11-09）**：新增第 9 个只读工具 `<ds>_sample_tables`，契约见 `interfaces.md §42`；`tables` 1..20、重复 400、未知表逐项 `table_not_found`；逐表 `limit`（1..1000 且受策略上限）与总 `max_bytes` 预算，超预算的余表返回 `budget_exceeded`、顶层 `truncated=true`；复用 `sample_data`，脱敏仍走出口统一路径。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` 全绿；`platform-mcp-server --test tools_e2e` **2/2**（9 个工具逐 schema 校验）；前端 `pnpm --dir frontend verify` 全绿。
    - **反向用例**：混合存在/不存在表 ⇒ 成功项与 `table_not_found` 并存；两张宽表 + 1 KiB 预算 ⇒ 第二张 `budget_exceeded`、顶层 `truncated`；去掉对应分支即变红。
    - **未执行**：e2e / 镜像（本次无对应改动）。

108. **B3-01 `table_stats`（2026-11-09）**：新增第 10 个只读工具 `<ds>_table_stats`，契约见 `interfaces.md §43`；MySQL 返回 engine / estimated_rows / data_length / index_length / auto_increment，`checksum=true` 时执行 `CHECKSUM TABLE`；PG 返回 reltuples / relation size / index size；SQLite 统计字段全 null。白名单、`missing_schema`、`table_not_found` 与现有 discovery 工具一致。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` 全绿；真 PG16 + MySQL 容器 **2/2**（PG size、MySQL engine/auto_increment/checksum、隐藏 schema Forbidden）；前端 `pnpm --dir frontend verify` 全绿。
    - **反向用例**：受限 schema 的 `table_stats` 必须 `Forbidden`；未知表 `table_not_found`；`checksum=false` 为 null、`true` 才扫表。
    - **未执行**：e2e / 镜像（本次无对应改动）。

109. **B3-02 `schema_snapshot`（2026-11-09）**：新增第 11 个只读工具 `<ds>_schema_snapshot`，契约见 `interfaces.md §44`；内部复用 `inspect_metadata`（200 表/页，最多 50 页），按 schema/table/columns/indexes/foreign_keys 归一化，排除 engine / 行估计 / size / auto_increment / checksum / charset / collation，输出 `sha256:<hex>`；不建表、不持久化。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` 全绿；`tools_e2e` **2/2**（11 工具逐 schema）；前端 `pnpm --dir frontend verify` 全绿。
    - **反向用例**：同一 schema 连续两次快照 hash 相同；`ALTER TABLE ADD COLUMN` 后 hash 变化；隐藏 schema 经 `inspect_metadata` 路径返回 Forbidden。
    - **未执行**：e2e / 镜像（本次无对应改动）。

110. **B3-03 结构化错误码设计提案（2026-11-09，未开工）**：新增 `docs/design-structured-error-codes.md`。现状 `code` 等于 HTTP 状态码、只能靠 message 区分；提案为 additive：保留状态码与旧 envelope，新增 `data.error.{code,message,retryable,details}`，MCP 业务码放 `error.data.code`，附 18 个候选业务码、三期迁移与反向用例。**未冻结契约、未改代码**，待评审确认 data 形状 / 词表 / details 范围后再开 S1。

111. **B3-03 S1：结构化错误码映射（2026-11-09）**：`platform-core` 新增 `ErrorCode`（§45 的 18 个业务码）、`PlatformError::error_code()` 与 `error_details()`；`TransactionLimitReached` 改为携带 `datasource_id` + `limit`，以便冻结 details。**不改任何 wire 形状**。
    - **验证**：fmt / clippy / check 全绿；`cargo test -p platform-core` **40/40**；`cargo test --workspace` 全绿。
    - **反向/穷举**：16 个 `PlatformError` 变体逐一断言业务码、HTTP、retryable；未识别变体回落 `internal_error` 的设计保留。
    - **未执行**：S2/S3 wire 变更（需后续独立 PR）。

112. **B3-03 S2：admin `data.error`（2026-11-09）**：`ApiError` 新增 `error_code` / `error_details`；`From<PlatformError>` / `From<GatewayError>` 填业务码与 details；`IntoResponse` 输出 `data.error.{code,message,retryable,details}`，429 同时保留旧 `retry_after_secs` / `quota_remaining` / `reset_at`；自定义 404 用新增的 `not_found`（契约 #301），其它自定义错误按状态回落。
    - **验证**：fmt / clippy / check 全绿；`platform-admin --lib` **70/70**；`cargo test --workspace` 全绿；真 PG16 `api_keys_http` **12/12**，`platform-admin` 全量 suite 全绿。
    - **未执行**：MCP S3（非 429 目前仍是 tool-result 文本错误，需单独确认形状）。

113. **B3-03 S3：MCP 结构化错误（2026-11-09）**：非 429 错误保持 `CallToolResult` 语义（`isError=true` + 原文本），在 `structuredContent.error` 携带 `{code,retryable,details}`；429 继续 JSON-RPC error，`error.data` 补 `retryable` / `details` 并保留旧三个字段。**不把工具执行错误升级为协议异常**。
    - **验证**：fmt / clippy / check 全绿；`platform-gateway --lib` **94/94**；`cargo test --workspace` 全绿。
    - **反向**：非 429 仍是 `Ok(CallToolResult)`、文本包含原错误；429 data 新增字段不影响旧字段。
    - **未执行**：S4 前端 / Skill / SDK 改用业务码。

114. **B3-03 S4：前端 / Skill 使用业务码（2026-11-09）**：新增 `ApiErrorDetail` / `ApiErrorPayload` 与 `apiErrorCode()`；`classifyMcpError` 优先按 `data.error.code` 映射（SQL / 参数 / 鉴权 / 不存在 / 限流 / 服务端），旧服务无业务码时回退 HTTP 状态与 message；Skill 改为优先读 REST `data.error.code`、非 429 MCP `structuredContent.error.code`、429 MCP `error.data.code`。
    - **验证**：`pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）。
    - **未执行**：e2e（本地无完整栈；错误分类不改变 UI 文案，仅影响调用方判断）。

115. **B3-03 S5：迁移与弃用说明（2026-11-09）**：新增 `docs/error-codes-migration.md`，说明 REST / MCP 429 / MCP 非 429 的读取位置、19 个业务码的客户端动作、`data` 从 null 变对象的唯一破坏点、message 弃用与回滚步骤。B3-03 Phase 1 文档收口。
    - 未改代码 / 契约 / wire。

116. **脱敏策略 JSON 批量编辑（2026-11-09）**：设置页策略编辑器新增「表单 / JSON」切换；JSON 模式直接编辑/粘贴规则数组（`[{column,strategy}]`），保存前校验数组形状、列名非空、策略枚举、大小写重复，错误就地提示；切换模式时在表单与 JSON 之间同步规则。补充 i18n 与 e2e spec（JSON 批量导入 → 保存 → 重开可见）。
    - **验证**：`pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）。
    - **未执行**：e2e（本地无完整栈；spec 已加入 `19-column-masks.spec.ts`）。

117. **全量本地 CI 脚本（2026-11-09）**：新增 `deploy/ci/local-all.sh`，串行执行 backend（fmt/clippy/check/test）→ compose config → db-tests → frontend verify → e2e（PG16 + platform-server + Playwright）→ security（cargo audit + trivy fs）→ coverage（非阻断）→ image build；支持 `--dry-run` 与五个 `--skip-*`，日志落 `.ci-local/<UTC>/`。`.ci-local/` / `.ci-cache/` 已加入 `.gitignore`。
    - **验证**：`bash -n deploy/ci/local-all.sh`、`--help`、`--dry-run` 均通过；已补齐宿主工具链后实跑全量。
    - **首跑失败 → 根因 → 复跑绿**：① trivy 把本地 `.pnpm-store` 当 Dropbox 密钥误报 → 跳过 `.pnpm-store` / `.ci-cache` / `.ci-local` / `target-cov` / `coverage`；② e2e 缺 Chromium 系统库（`libglib-2.0.so.0`）→ `playwright install --with-deps`；③ `run_step` 的 `if fn | tee` 会吞函数失败（e2e 失败仍报 PASS）→ 改为 `( set -e; fn )` 子 shell + `PIPESTATUS`；④ S2 后 login e2e 仍断言 `data==null` → 改为 `data.error` 一致。
    - **最终全量（2026-11-09）**：**8/8 PASS**（backend 8s / config 0s / db-tests 106s / frontend 7s / e2e 183s / security 34s / coverage 43s / image 109s）；e2e **47 passed / 8 skipped**；coverage 行覆盖 **58.71%**（region 59.98%，function 57.61%）。
    - **未覆盖**：K8s helm/kubeconform/promtool、tag 发布链路、真集群。

118. **发布镜像 zlib1g 安全更新（2026-11-09，v0.0.10 tag 发布红）**：`v0.0.10` 的 `tag_push` 中 `release-amd64` 在 `trivy image (blocking)` 报 **2 个 HIGH**（`zlib1g` CVE-2026-76844 / CVE-2026-85091，已装 `1:1.3.dfsg+really1.3.1-1+b1`，修复版 `...-1+deb13u1`）；`release-manifest` 仅因 `await amd64` 级联失败，arm64 正常。根因同 #86：Debian 安全更新只进 `trixie-security`，`deploy/Dockerfile.allinone` 的显式升级列表此前只含 `apt` / `libapt-pkg7.0`。**修复**：把 `zlib1g` 加入 `apt-get install --only-upgrade` 列表（未加 `.trivyignore` 豁免——有官方修复版本）。
    - **验证**：本地 `docker build` amd64 成功（2m58s）；同参数 trivy（`--severity HIGH,CRITICAL --ignore-unfixed --ignorefile .trivyignore.yaml --exit-code 1`）扫描新镜像 **0 漏洞 / exit 0**。
    - **反向验证**：同一 Dockerfile 去掉 `zlib1g` 重建对照镜像 → **2 HIGH（zlib1g）/ exit 1**，与线上失败一致；恢复后 0。
    - **未执行**：arm64 镜像重扫（本地仅 amd64）；tag 重发由维护者执行。

119. **SSH 隧道数据源契约冻结（2026-11-10，未开工）**：`interfaces.md` 新增 §46（形状/校验/存储/加密作用域/指纹/错误与开关/兼容/反向用例/本版不做），并在 §45.2 词表新增业务码 `ssh_tunnel_unreachable`（502、`retryable=true`、`details.datasource_id`），词表 19 → 20；§45.3 / §45.5 同步「20 个业务码」与「隧道失败不得落成 `database_error`」。
    - **决策**：① SSH 凭据 v1 只支持加密列，不支持 `env`/`vault`/`k8s` 引用（记入 §46.9）；② 新增隧道专用业务码，便于前端区分「跳板机不通」与「数据库不通」。
    - **范围**：本次仅冻结契约与计划书，**未改代码、未加迁移**。实现按计划书 S0–S6 推进；S1 落 `021_ssh_tunnel.sql`、`PlatformError::SshTunnelUnreachable` 与 `ErrorCode` 新枚举项。
    - **计划书**：`docs/ssh-tunnel-plan.md`（v0.2；含 Q1 不做 / Q4 新增业务码的决策记录）。
    - **未执行**：`cargo` / 前端 / 真机（本次无代码改动）。

120. **依赖升级 rmcp 3.9 + sqlite advisory 登记（2026-11-10）**：`cargo audit` 在 main 上报 2 个新 advisory（advisory 库实时拉取，晚于上次全绿记录）。`backend/Cargo.toml` 的 `rmcp` 由 `3.8` 升到 `3.9`（`Cargo.lock`：`rmcp 3.8.0 -> 3.9.0`，`RUSTSEC-2026-0462` Streamable HTTP 客户端无界缓冲），MCP 服务端 / 联邦客户端代码零改动；`libsqlite3-sys 0.37.0`（`RUSTSEC-2026-0459`）被 `sqlx-sqlite 0.9.0` 锁死（sqlx 最新稳定版即 0.9.0），按既有策略登记进 `backend/.cargo/audit.toml`，注明暴露面仅 `db_type=sqlite` 数据源与「sqlx 发布 >0.9.0 后复核」条件。
    - **验证**：`cargo fmt --all --check`、`clippy --workspace --all-targets -D warnings`、`check --workspace --all-targets` 全绿；`cargo test --workspace` 全绿；`platform-gateway --lib` **94/94**；`platform-mcp-server --test tools_e2e` **2/2**；`cargo audit` 由「2 vulnerabilities」变为 **exit 0**（余 3 条 unmaintained 仅 warning，非阻断）。
    - **未执行**：真 PG16（本次无 SQL / 存储改动）、前端、e2e、镜像。

121. **SSH 隧道 S0 spike 完成（2026-11-10，未接线）**：新增 `docs/spike-ssh-tunnel.md`，结论=采用 `russh 0.65.1`（`default-features=false` + `ring`,`rsa`，精确固定版本）。实测：1.94-slim 内可编译（dev 15s / release 15.74s、独立产物 4.5 MB）；密码认证、主机密钥 pin（错指纹必拒）、`direct-tcpip` 到 PG16 拿到 `SSLRequest` 应答 `N`、本地监听 + `copy_bidirectional` 转发均通过。依赖增量 **+107 全量 / +106 normal**（新增 75 包，无新增 `-sys`），`cargo audit` **exit 0**（无新增 advisory）。
    - **关键运维事实**：`linuxserver/openssh-server` 默认 `AllowTcpForwarding no`，会让通道打开直接被拒且两侧都不提示原因；最小权限应为 `local` + `PermitOpen`。
    - **API 事实（防照抄旧示例）**：0.65 的 `check_server_key` 收 `PublicKeyOrCertificate`（证书分支 v1 直接拒）；`Channel` 不实现 `AsyncRead/AsyncWrite`，须 `into_stream()` 得到 `ChannelStream`。
    - **新风险 R8**：链上 3 个 release candidate（`rsa 0.10-rc` / `ssh-key 0.7-rc` / `pkcs1 0.8-rc`）——固定版本 + 升级即重跑 spike 六条；S2 评估去掉 `rsa` feature。
    - **未执行**：接线后的二进制 / 镜像增量、并发 channel、真实 `sqlx` 经隧道（S5）。

122. **SSH 隧道 S1：存储 / 加密作用域 / 业务码（2026-11-10）**：迁移 `021_ssh_tunnel.sql` 新增 `ssh_tunnel JSONB` / `ssh_secret_enc TEXT` / `ssh_key_version INT` 与 `CHECK (ssh_secret_enc IS NULL OR ssh_tunnel IS NOT NULL) NOT VALID`；`DataSourceRecord` 与 `DataSourceRepo`（`save` / `insert_new` / `update` / `get` / 列表）全链路读写三列。`platform-datasource` 新增作用域加密 `encrypt_scoped` / `decrypt_scoped` / `decrypt_parts_scoped` / `rewrap_scoped`（AAD = `{datasource_id}#{scope}`，scope ∈ `db-credential` / `ssh-secret`），既有 `encrypt`/`decrypt` 的 AAD **不变**（存量密文可解）。`platform-core` 新增 `PlatformError::SshTunnelUnreachable`（HTTP **502**、`retryable=true`、`details.datasource_id`）与 `ErrorCode::SshTunnelUnreachable`（词表 20 个）。`platform-cli credential reencrypt` 同时轮换 `ssh_secret_enc` 并保持作用域。
    - **格式约定**：`ssh_secret_enc` 存 `CredentialRef::Encrypted` 的 JSON 序列化（ciphertext + nonce + key_version），与 `credential_ref` 同构；`ssh_key_version` 冗余列便于按版本扫描。
    - **验证**：`fmt` / `clippy -D warnings` / `check --workspace --all-targets` / `cargo test --workspace` 全绿；真 PG16 `platform-storage --test repos --test-threads=1` **33/33**，且在**全新库**（001–021 全链迁移）与**增量库**（020 上补 021）各跑一遍均通过。
    - **反向用例**：① 库里删掉 `datasources_ssh_secret_needs_tunnel` 后 `ssh_tunnel_columns_round_trip_and_enforce_check` FAILED（半配置被接受）；② 把 `scoped_aad` 改成忽略 scope 后 `scoped_ciphertexts_do_not_cross_purposes` / `scoped_rewrap_preserves_scope_and_version` FAILED；恢复后均转绿。
    - **未执行**：管理面 DTO / 前端（S4）、隧道内核与接线（S2/S3）、真机 sqlx 经隧道（S5）。

123. **SSH 隧道 S2：隧道内核（2026-11-10）**：新增 `platform-datasource/src/tunnel.rs`（≈650 行含测试）。`SshTunnelConfig::validate` 按 §46.2 校验（host/user/pin 形状/超时/keepalive/密码/私钥可解析），`open()` 建连 → 认证 → 绑 `127.0.0.1:0` → 起 supervisor；每个连接一个 `direct-tcpip` channel + `copy_bidirectional`；supervisor 固定端口重连（1/2/5/10s **封顶**，连续 10 次失败置 `Down` 但继续按 10s 重试），指标 `platform_ssh_tunnel_state` / `..._reconnects_total` / `..._handshake_seconds`。依赖 `russh = "=0.65.1"`（`default-features=false` + `ring`,`rsa`）落 `backend/Cargo.toml`。失败一律 `SshTunnelUnreachable(datasource_id)`，原因只进日志与 `TunnelState::Down`，不污染 `data.error.details`（§45.2 冻结）。
    - **验证**：`fmt` / `clippy -D warnings` / `check --workspace --all-targets` / `cargo test --workspace`（54 个 suite）全绿；`cargo audit` **exit 0**（632 依赖，无新增 advisory）。
    - **单元用例 8 条**：配置校验边界（pin 形状 4 个反例、超时/keepalive 越界、空密码、坏私钥）、`reconnect_backoff` 封顶、`Debug` 不泄露口令。
    - **真机用例 3 条**（`tests/ssh_tunnel_live.rs`，`--ignored` + `SSH_TUNNEL_*` 环境）：① 经真实 sshd 转发到 PG16 并拿回 `SSLRequest` 应答；② 错指纹 ⇒ `SshTunnelUnreachable("ds-live")`；③ 运行中重启跳板机 ⇒ 固定本地端口上自愈（实测 14.68s 恢复，未重建监听端口）。
    - **未执行**：接入 `DataSourceSpec`/`build_adapter`（S3）、管理面（S4）、`sqlx` 池经隧道（S5）。

124. **SSH 隧道 S3：接线（2026-11-10）**：`DataSourceSpec` 新增 `ssh_tunnel: Option<SshTunnelSpec>`（`secret` 为 `CredentialRef`，与 DB 口令同一套解析/轮换）；`fingerprint` 追加 `ssh_tunnel` 规范化块与 `ssh_secret_digest`（sha256 序列化信封，AEAD 新 nonce ⇒ 重存即重建）。`DataSourceHandle` 持有 `Arc<SshTunnel>`；`register_from_spec_with_fingerprint` 先建隧道再建读写两池，两池都指向 `127.0.0.1:<临时端口>`；`health_check` 在隧道 `Down` 时直接返回 `ssh_tunnel: <reason>`，不打 DB。新增 `RegistryOptions`（`PLATFORM_SSH_TUNNEL_ENABLED` / `PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY`，默认均 false），**关闭时建池失败（fail-closed，绝不回落直连）**；reconcile 每轮读取一次。`CredentialResolver` 新增默认方法 `resolve_scoped`（默认 `CredentialNotFound`，防静默退化），`CompositeResolver` 委托 `EncryptedResolver::decrypt_scoped`。管理面 `spec_from_record` 从两列重建隧道 spec。
    - **验证**：`fmt` / `clippy -D warnings` / `check --workspace --all-targets` / `cargo test --workspace`（54 suite）全绿；`cargo audit` exit 0。
    - **新增单测**：指纹随隧道/密钥/指纹 pin 变化、无关字段不变；sqlite+隧道 ⇒ `Config`；开关关闭 ⇒ `Config`（fail-closed）。
    - **真机 4/4**（真实 sshd + PG16，`--ignored`）：`registry_reaches_postgres_through_the_tunnel`（registry 建隧道池 → `ping` 通 → `health_check` = Healthy）、字节转发、错指纹拒绝、跳板机重启自愈。
    - **已知限制**：S3 暂不支持私钥 passphrase（单列只放一个信封，需第二列或信封扩容）；已记入计划书 §13 Q7，S4 前定。

125. **SSH 隧道 S4：管理面（2026-11-10）**：`DataSourceUpsertRequest` / `DataSourceTestRequest` 接受 `ssh_tunnel` + 三个只写入站字段（`ssh_password` / `ssh_private_key` / `ssh_private_key_passphrase`）；`DataSourceDto` 新增 `ssh_tunnel`（只含非密字段）与 `has_ssh_secret`，不回显任何密钥。校验按 §46.2 映射成 **400 `invalid_argument`**（sqlite+隧道、pin 形状、auth 枚举、超时/keepalive 越界、私钥不可解析）；**开关关闭时写入即 400**（§46.6）。更新语义：不传新密钥则沿用已存密文（且 `auth` 变化必须给新密钥，否则 400）；不传 `ssh_tunnel` 则清空三列（回到直连）——修掉了 S1 遗留的「编辑即清空隧道」隐患。审计快照只记 `ssh_tunnel` 非密字段与 `has_ssh_secret`。**Q7 已决**：私钥 passphrase 在写入时解析并**规范化为无加密 PEM** 后再 AES-GCM 加密存储（`normalize_private_key`），passphrase 本身不落库，因而不需要第二列。
    - **验证**：`fmt` / `clippy -D warnings` / `check --workspace --all-targets` / `cargo test --workspace`（54 suite）全绿；`cargo audit` exit 0；真 PG16 `platform-admin --test datasource_http` **3/3**（新增 2 例：建源+脱敏+更新保留+清空、三类 400）。
    - **反向用例**：把「无新密钥时沿用已存密文」改成写 `None` 后，`create_with_tunnel_persists_and_redacts` **FAILED**（更新把隧道密钥清空 = 静默失效）；恢复后通过。
    - **未执行**：前端表单 / i18n / e2e（S6）、`sqlx` 池经隧道在跳板机重启后的曲线（S5）。

126. **SSH 隧道 S5：真机收口（2026-11-10）**：新增 `platform-datasource/tests/ssh_tunnel_pool_live.rs`（3 条 `#[ignore]` + `SSH_TUNNEL_*` 环境）：① **池级自愈** —— registry 建隧道池 → `ping` 通 → 编排方在测试窗口内重启跳板机 → 池自行恢复（实测 12.29s，**本地端口不变**，池无需重新解析目标）；② **认证失败归类** —— 错 SSH 口令 ⇒ `SshTunnelUnreachable`（HTTP 502），不是 `DatabaseError`；③ **通道上限** —— `max_channels=1` 时第二条连接被立即关闭（EOF/重置），不挂起。
    - **验证**：`fmt` / `clippy -D warnings` / `check --workspace --all-targets` / `cargo test --workspace`（55 suite）全绿；`cargo audit` exit 0；真机 3/3（其中池级自愈由宿主 `docker restart sshd-live` 在 4s 处触发）。
    - **未覆盖**：`health_check` 的 `Down` 短路（需连续 10 次失败 ≈70s 才会置 Down，S5 未等）；并发 `max_connections` 级别的吞吐压测；镜像 / 部署。
    - **运维前提复述**：跳板机需 `AllowTcpForwarding local`（默认 `no` 会静默拒转发，见 `docs/spike-ssh-tunnel.md §3.2`）。

127. **SSH 隧道 S6：前端（2026-11-10）**：`types/datasource.ts` 新增 `SshTunnel` 与 `ssh_tunnel` / `has_ssh_secret` 字段；`DataSourceForm` 增加「SSH 隧道（可选）」区（开关 / 跳板机 host+port / user / 认证方式 / 密码或私钥+口令 / 主机密钥指纹 / 握手上限 / 保活），sqlite 下整块隐藏；密钥是只写字段（编辑时留空 = 沿用，提示「留空则不修改」），关闭开关即 `ssh_tunnel: null`（清空回直连）；i18n 中英 24 个键；新增 `e2e/24-ssh-tunnel.spec.ts`（UI 填写 → 保存 → 用 API 断言非密字段与 `has_ssh_secret`，并断言响应不含 `ssh_password`/`ciphertext`/`nonce`）。`deploy/ci/local-all.sh` 的 e2e 栈补 `PLATFORM_SSH_TUNNEL_ENABLED=true`（否则录入隧道会 400）。
    - **验证**：`corepack pnpm --dir frontend verify` 全绿（format / lint / stylelint / type-check / build）；真栈 e2e **1 passed（6.7s）**（PG16 + platform-server + Vite + Chromium，`--no-deps --workers=1`）；`bash -n deploy/ci/local-all.sh` OK。
    - **环境**：工具链镜像补齐 Playwright 的 Chromium 系统库（此前 e2e 报 `libglib-2.0.so.0` 缺失），镜像为本地 gitignored 资产，不入库。
    - **未执行**：全量 e2e 套件（只跑受影响的 24 号 spec）、其他浏览器（仅 chromium）。

128. **SSH 隧道收尾（2026-11-10）**：补齐 S5 遗留的「隧道 Down 时健康短路」用例 `health_short_circuits_when_tunnel_is_down`（真机：编排方启测 2s 后停掉 sshd，健康检查在下一次轮询即返回 `ssh_tunnel: …`，实测 5.12s 内判定，无需等 10 次失败退避）。**Down 在会话断开时立即置位**，10 次失败只用于细化 `reason`——这一点已写进用例注释，避免后人误以为要等 78s。
    - **本功能遗留清单（后续可选，不阻塞发布）**：① 隧道 `Down` 期间池内已有连接的行为只做了 `ping` 级验证，未做并发查询压测；② 全量 e2e 与多浏览器（仅 chromium）未纳入常态；③ 镜像 / K8s 部署链路未单独验证（纯 Rust 依赖，无新系统包）；④ 跳板机运维前提 `AllowTcpForwarding local` + `PermitOpen` 需写入部署 runbook；⑤ `russh` 链上 3 个 RC 依赖，升级须重跑 `docs/spike-ssh-tunnel.md §3` 六条。
    - **验证**：`cargo fmt` / `clippy -D warnings` / `cargo test --workspace` 全绿；新增用例真机实跑 **ok（5.12s）**，其余 3 条真机用例在 S5（#126）已分别验证；**全量 e2e 44 passed / 12 skipped / 0 failed（2.9m，全新库 + chromium）**。
    - **环境注意（本次踩到）**：e2e 的 `platform-server` 必须与 PG 同网络命名空间（容器里用 `--network host`），否则 18/23 号 spec 里 `host=127.0.0.1` 的数据源连不上 PG，工具列表缺 `<ds>_list_tables`，表现为 404 假失败。改网络后两条 spec 立即转绿。

---

129. **0.0.11 线上缺陷修复：MySQL 合法标识符 / 默认库 / 5.5 只读事务（2026-11-16）**：按 `dataaigateway-0.0.11-bug-report.md` 修复三个高优缺陷，契约先冻结于 `interfaces.md §47`（同步修订 §8.3 #5 与 §41 / §42 / §43 / §44 的 plain identifier 口径）。
    - **标识符**：`safe_ident` 的 `[A-Za-z0-9_$]` 白名单被移除；目录类工具接受任意**非空**表名，`describe_table` / `table_stats` 继续走绑定参数，`sample_data` / `table_stats(checksum)` / SQLite PRAGMA 改为方言安全引用（PG / SQLite 双引号内部翻倍，MySQL 反引号内部翻倍）。`metadata_tables` / `sample_tables_arg` 同步改为只拒绝空名字。`images-keyword` / `system-goto page path` / `函数说明` / 含引号与反引号的名字均可读写。
    - **默认库**：MySQL 的 `DATABASE()` 为 NULL 时错误消息改为 `missing_default_schema: …`；`POST/PUT /datasources` 与 `/datasources/test` 要求 MySQL 提供非空 `database`（400），前端表单对 MySQL 校验必填。PostgreSQL / SQLite 规则不变；存量行不受影响，编辑时补库。
    - **MySQL 5.5**：`MySqlAdapter` 首次取数读 `SELECT VERSION()` 并缓存能力；MySQL < 5.6.5 / MariaDB < 10.0 跳过 `START TRANSACTION READ ONLY`，只读仍由守卫的语句白名单承担；MySQL 8 / MariaDB ≥ 10 行为不变。无迁移、无新配置项。
    - **不做**：`information_schema` 仍按 §8.3 #1 默认拒（可显式加入 `allowed_schemas`）。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **55 suites / 587 passed / 0 failed / 16 ignored**；真 PG16 `deploy/ci/db-tests.sh` **22 suites / 127 passed / 0 failed / 无静默跳过**，`platform-admin --test datasource_http` **4/4**；真容器 `platform-datasource --test containers -- --ignored` PG16 + MySQL 8 **2/2**（含带 `-` / 空格 / 中文 / 引号 / 反引号表名），MySQL **5.5.62** 只读查询 **1/1**；前端 `corepack pnpm --dir frontend verify` 全绿（首跑 type-check 报 `form.database` 可能 undefined，改用可选链后复跑绿）；真栈 e2e `02-datasource.spec.ts` **4 passed**（新增「MySQL 未填数据库不能保存」用例，PG16 + platform-server + Vite + Chromium）。
    - **反向用例**：① 去掉标识符转义 ⇒ `sqlite_accepts_identifiers_that_need_quoting` FAILED（`a"b` 语法错误）；② 强制 `mysql_readonly_txn_supported` 为 true ⇒ MySQL 5.5 用例 FAILED（1064 near `READ ONLY`，与线上反馈一致）；③ 去掉 create 的 `validate_database` ⇒ `mysql_without_database_is_rejected` FAILED（返回 200 而非 400）；恢复后均转绿。
    - **未执行**：全量 e2e（只跑受影响的 02 号 spec）、镜像构建、真集群。

130. **数据源服务器版本探测（2026-11-16）**：`HealthReport` 新增 `server_version`（`interfaces.md §48`），健康探测成功时附带一次轻量版本查询：PG `current_setting('server_version')`、MySQL / MariaDB `VERSION()`、SQLite `sqlite_version()`；查询失败或不可得为 `null`，**不改变健康结论**（与 ping 共享 5s 预算，best-effort）。
    - **生效端点**：`POST /datasources/test`、`POST /datasources/{id}/test` 的 200 响应；列表 / 详情 `health` 同形状。
    - **前端**：测试连接成功提示展示版本（表单 / 列表行 / 详情），详情健康行展示 `版本 <ver>`；MySQL < 5.6.5 追加 warning 提示只读事务降级（§47.4），仅提示不阻断。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **55 suites / 587 passed / 0 failed / 16 ignored**；真 PG16 `db-tests.sh` **127 passed / 0 failed**；真容器 PG16 + MySQL 8 **2/2**、MySQL **5.5.62 1/1**（均断言 `server_version` 前缀）；前端 `pnpm verify` 全绿；真栈 e2e `08-test-connection.spec.ts` **6 passed**（含新增「测试成功展示数据库版本」）。
    - **未执行**：全量 e2e、镜像构建、真集群。

131. **information_schema 只读访问放开（2026-11-16）**：`execute_query` / `execute_statement` 的只读语句在 `allowed_schemas` 为空时允许访问 `information_schema`（`interfaces.md §49`，修订 §8.3 #1；§47.5 的「本版不做」同步作废）；其它系统 schema（PG `pg_catalog` / `pg_toast`、MySQL `mysql` / `performance_schema` / `sys`）仍默认拒；非空白名单仍须显式列入，默认 schema 仍取列表第一个元素。
    - **安全边界**：空白名单本就没有 schema 级边界（可读全部非系统 schema）；有白名单的数据源保持精确匹配，避免 catalog 泄露隐藏 schema 的元数据。
    - **预检一致**：`/api/v1/mcp/sql/precheck` 与 `execute_query` 共用同一判定，不会出现「预检放行、执行拒绝」。
    - **前端 Skill 资产**：`mcp-skill.md` 补充空白名单 / 白名单两种 catalog 用法。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **55 suites / 590 passed / 0 failed / 16 ignored**；`platform-mcp-server --lib sql_guard` **16/16**；真 PG16 `platform-admin --test sql_precheck_http` **5/5**（新增：空列表允许 catalog、`pg_catalog` 仍拒、白名单源拒绝 catalog）；真 PG16 `db-tests.sh` **128 passed / 0 failed**；前端 `pnpm verify` 全绿。
    - **反向**：去掉 `is_catalog_schema` 例外 ⇒ `catalog_schema_is_readable_with_an_empty_allow_list` 与 `precheck_catalog_schema_follows_the_allow_list` FAILED；恢复后转绿。
    - **未执行**：真 MySQL 执行链路（守卫逻辑为方言无关单测，预检用真 PG16 覆盖）、全量 e2e、镜像。

132. **MySQL 写路径事务协议兼容（2026-11-16）**：排查 §47.4 只读事务之外的写路径时发现，`mysql_statement` 的 `expect_rows=false` 分支用**预处理协议**（`sqlx::query`）执行，导致 MySQL 的 `BEGIN` / `COMMIT` / `ROLLBACK`（以及 `CREATE PROCEDURE` 等 DDL）报 **1295** `This command is not supported in the prepared statement protocol yet`。影响 **MySQL 8 与 5.5 的 P2b 会话事务**（P2b 现有用例仅覆盖 SQLite，未暴露）。修复：写路径非结果语句统一改走简单协议（`sqlx::raw_sql`），`rows_affected` 不变。
    - **影响面**：P1 自动提交（`START TRANSACTION` / DML / `COMMIT`）在 MySQL 8/5.5 均正常；P2b 会话事务恢复；含 `CALL` / `RETURNING` 的 `expect_rows=true` 路径不变。
    - **契约**：§20.5.3 补「MySQL TCL/部分 DDL 必须走简单协议」的方言注意；wire 形状与错误码不变。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **55 suites / 590 passed / 0 failed / 16 ignored**（含 SQLite 会话事务全套）；真容器 PG16 + MySQL 8 **2/2**（MySQL 8 新增 `BEGIN` / `ROLLBACK` 断言，回滚后的行不可见）；MySQL **5.5** 读 / 写 / 会话事务 **3/3**（`mysql55_privileged_writes_and_session_transactions` 覆盖 P1 自动提交与 P2b `BEGIN…COMMIT`）。
    - **反向**：修复前两条新用例均以 `1295 ... prepared statement protocol` 变红（MySQL 8 与 5.5 各复现一次）；改回 `sqlx::query` 后同样变红。
    - **未执行**：全量 e2e（无前端改动）、镜像、真集群。

133. **SAVEPOINT / ROLLBACK TO SAVEPOINT 真机用例（2026-11-16）**：补齐 §20.5.4 #4 的真机覆盖。MySQL 8：`BEGIN → INSERT → SAVEPOINT sp1 → INSERT → ROLLBACK TO SAVEPOINT sp1 → INSERT → COMMIT`，断言只回滚 savepoint 之后的行（保留 1002/1004，丢弃 1003）；MySQL **5.5.62** 跑同一链路（保留 10/11/12/14，丢弃 13）。平台层新增 SQLite 真库用例 `rollback_to_savepoint_keeps_the_transaction_open`：`ROLLBACK TO SAVEPOINT` 后 `committed=pending`、`transaction.state=open`、句柄不失效，提交后只落 1/3 两行。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **55 suites / 591 passed / 0 failed / 17 ignored**；`platform-mcp-server --test session_transactions` **12/12**；真容器 MySQL 8 **1/1**、MySQL 5.5 **2/2**；真 PG16 `db-tests.sh` **128 passed / 0 failed**。
    - **说明**：本次只补测试，无生产代码 / 契约 / 迁移变更（§20.5.4 #4 早已冻结该语义）。
    - **未执行**：全量 e2e、镜像、真集群。

134. **数据库适配器测试矩阵补全（2026-11-16）**：按「适配器矩阵」补齐近期改动的真机覆盖；纯测试补充，无生产代码 / 契约 / 迁移变更。
    - **MySQL 5.5**：新增 `mysql55_metadata_ddl_and_default_schema` —— `list_tables` / `describe_table`（列注释、主键、FK、索引、`images-keyword` / 中文表名）/ `sample_data` / `table_stats(checksum)` / `search_schema_page`；写路径 `CREATE PROCEDURE` + `CALL` 多结果集（`additional_result_sets=1`）；无库 DSN 的 `missing_default_schema`。
    - **MySQL 8**：`CREATE PROCEDURE` 改由写路径创建（验证简单协议 DDL）；新增 `RELEASE SAVEPOINT` 链；补无库 DSN 的 `missing_default_schema`。
    - **PG16**：容器用例新增写池会话事务 `BEGIN → SAVEPOINT → ROLLBACK TO → RELEASE → COMMIT`（只落 1/3）；`PLATFORM_TEST_PG=1` 的 tools 层过期 / 提交用例实跑通过。
    - **SQLite**：`rollback_to_savepoint_keeps_the_transaction_open` 增加 `RELEASE SAVEPOINT`（提交后 1/3/4）。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` **55 suites / 591 passed / 0 failed / 18 ignored**；容器矩阵 PG16 + MySQL 8 **2/2**、MySQL **5.5 3/3**、`describe_table_containers` **2/2**、`statement_timeout_containers` **1/1**；真 PG16 `db-tests.sh` **128 passed / 0 failed**。
    - **未覆盖（按选定范围排除）**：tools 层 MySQL 真机链路（`execute_query` 读 `information_schema`、策略 / 审计）；只做适配器与平台状态机，不额外做并发压测。

135. **tools 层 MySQL 真机链路（2026-11-16）**：新增 `platform-gateway/tests/mysql_tools_live.rs`，在真实 MySQL **8.1** 与 **5.5.62** 上走完整 `McpRouter → DatasourceToolBackend → DatabaseTools → adapter` 链路（`#[ignore]`，需 Docker；端口用 `PLATFORM_TESTCONTAINERS_MYSQL_PORT` / `..._MYSQL55_PORT`）。
    - **information_schema**：空 `allowed_schemas` 下 `execute_query` 读 `information_schema.tables` 返回目标表；`mysql.user` 仍按 §49 拒绝。
    - **策略**：`execute_query` 的 `max_rows=2` 对 5 行投影生效（2 行 + `truncated=true`）；`enabled=false` 后工具从 `tools/list` 消失、直调被拒。
    - **审计**：`ToolGovernor` + 录制型 `AuditSink` 断言三条记录（2 ok / 1 rejected），`tool_name` / `datasource_id` / `result_rows` 正确。
    - **验证**：fmt / clippy / check 全绿；`cargo test --workspace` **56 suites / 591 passed / 0 failed / 20 ignored**；MySQL 8.1 / 5.5 tools 链各 **1/1**；真 PG16 `db-tests.sh` **128 passed / 0 failed**。
    - **说明**：新增 `platform-gateway` dev-deps `testcontainers` / `testcontainers-modules`；无生产代码 / 契约 / 迁移变更。
    - **未覆盖**：QPS / `daily_quota` 的 MySQL 真机（governor 单测已覆盖限速语义）、全量 e2e、镜像 / 集群。

136. **gateway_status 下发数据源版本（2026-11-16）**：`DatabaseTools::status` 改为 async，出参加 `datasources: [{id, db_type, server_version}]`（只含调用者通过 `datasource` 授权的源；`features` 增 `server_version`）；`GatewayStatusProvider` 随之为 async。健康检查复用同一缓存。
    - **缓存**：`DataSourceHandle.version_cache: Arc<OnceCell<Option<String>>>` —— 首次成功查询后**跨 clone 共享**；失败 / 超时不缓存、下次重试；连接池重载 / 重建（新 Handle）重置；status 每源 2s 超时，取不到为 `null`。新增用例在**停库后**再次 status，仍返回缓存版本。
    - **发现并修复一个真 bug**：最初用普通 `OnceCell` 字段，`get()` 每次 clone 得到**独立空缓存**，第二次 status 又会查库（停库后变 `null`）；改 `Arc<OnceCell>` 后共享。反向：去掉 `Arc` ⇒ 停库后的第二次 status 版本变 `null`，用例变红。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **56 suites / 592 passed / 0 failed / 20 ignored**；`platform-mcp-server --lib status_*` **4/4**；真容器 MySQL 8.1 / 5.5 tools 链路各 **1/1**（含 `gateway_status` 版本与停库后缓存）；真 PG16 `db-tests.sh` **128 passed / 0 failed**；前端 `pnpm verify` 全绿。
    - **未覆盖**：版本无 TTL——数据库原地升级后需重建连接池 / 重启才更新；未做多源并发填充压测。

137. **版本缓存 TTL（2026-11-16）**：`DataSourceHandle` 的版本缓存由永久 `OnceCell` 改为 `Arc<Mutex<VersionCache>>`，默认 TTL **300s**（`DEFAULT_SERVER_VERSION_TTL`）；到期后下一次 `gateway_status` / 健康探测重新查询并刷新，数据库**原地升级**无需重启或重建连接池。探测失败时保留旧值（stale-while-error）且不更新时间戳，后续调用继续重试；首次失败不缓存。新增 `DataSourceRegistry::with_version_ttl` 供测试 / 嵌入方覆盖。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **56 suites / 594 passed / 0 failed / 20 ignored**；TTL 单测 **2/2**（TTL 内复用、过期刷新、失败保留旧值、首次失败重试）；真容器 MySQL 8.1 / 5.5 tools 链仍 **1/1**（停库后 TTL 内命中缓存）；真 PG16 `db-tests.sh` **128 passed / 0 failed**。
    - **未覆盖**：TTL 未做成部署级配置项（当前为常量，需要时再加 config / env）；未做长期运行下的缓存刷新压测。

138. **数据源健康快照与异常解耦（2026-11-30，Issue #335）**：`DataSourceRegistry` 新增进程内健康快照（`cached_health` / `record_health`，`register`/`remove` 与连接池重建时清空），`GET /api/v1/datasources` 与 `GET /{id}` 改为只读快照、**请求路径不再做 live 探测**；`POST /datasources/{id}/test` 仍是实时探测并回写快照。`health_check_all` 改为 `buffer_unordered(4)` 有界并发，reporter 使用 `MissedTickBehavior::Delay`，避免异常源把 15s 一轮拖成连续探测。前端「刷新健康」改为最多 4 并发，消除整页 `/test` 连接风暴。
    - **根因**：旧 list 对当前页逐行串行探测（每源 5s），page_size=100 时前端 30s 超时、`AppListPage` 用错误页替换整表，删除入口消失；DELETE 后端本身不查健康。
    - **契约**：`interfaces.md §48.1`（additive），`health` 语义为后台快照，`null` 表示未探测、不得显示为异常；wire 形状不变。
    - **反向用例**：`health_for` 回退 live 探测 ⇒ `list_health_is_a_snapshot_then_serves_warmed_cache` 首次 null 断言变红；`register/remove` 不清缓存 ⇒ `cached_health_never_probes_and_is_cleared_on_register_and_remove` 变红；`health_check_all` 回退串行/无界 ⇒ `health_check_all_is_bounded` 的峰值断言变红。
    - **未覆盖**：`GET /datasources` 仍先取全租户行再内存分页（既有实现，本批未改）；健康快照新鲜度以 `checked_at` 为准，首轮/re-register 后短暂 `null`。

139. **TOTP 登录两步验证（2026-11-30，Issue #335）**：新增 RFC 6238 TOTP（HMAC-SHA1 / 6 位 / 30s / ±1 窗口，20 字节 secret），登录改为两阶段：密码通过后返回 300s `challenge`（独立派生签名域，绑定 `sub/tenant_id/token_version`，不能当 Bearer），`POST /auth/login/totp` 校验动态码后签发会话。自助端点 `/auth/totp/{status,setup,activate,disable}`（setup 需密码、disable 需密码+当前码），管理员 `POST /users/{id}/totp/reset`（清空绑定并 bump `token_version`）。secret 以 `user-totp` scope 加密存入 `users.totp_secret_enc`（迁移 `022_totp.sql`）；登录成功原子消费 `totp_last_step` 防重放；主密钥轮换 CLI 同步覆盖 `totp_secret_enc`。前端登录页第二步骤、HeaderBar「安全设置」弹窗、用户页 TOTP 状态与管理员重置，zh/en i18n 同步。
    - **契约**：`interfaces.md §4.1`（两步登录）、`§5.3`（`totp_enabled` + reset）、`§9.5`（轮换覆盖）、`§46.4`（`user-totp` scope）、新增 `§51 TOTP 两步验证`（additive，含兼容性与反向清单）。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **58 suites / 618 passed / 0 failed**（较基线 598 +20）；真 PG16 `db-tests.sh` **144 passed / 0 failed**（新增 `totp_repo` 5/5、`totp_http` 5/5，确认未 skip）；前端 `pnpm verify` 五项全绿；Playwright `25-totp.spec.ts` 连跑 **2/2 passed**（自助开启 → 二次登录 → 管理员重置免码）。
    - **反向**：`consume_totp_step` 的 `<` 临时改 `<=` ⇒ `setup_requires_password_and_then_two_step_login_works` 的同码重放断言 FAILED（实测 200 ≠ 400），恢复后通过；RFC 向量、challenge/会话双向拒收、setup 密码、跨租户 reset 均有正向用例。
    - **未覆盖**：TOTP 轮换只有单测（v1→v2 可解、scope/AAD 不漂移），未做真库 CLI 轮换集成；无恢复码 / WebAuthn / SMS / 按租户强制策略；challenge 与失败计数为进程内（多副本各自独立）；同一 30s 步长只能成功登录一次。

140. **SQL 编辑器（TiSQLEditor）P1/P2/P3 落地（2026-11-30）**：计划书 `docs/sql-editor-plan.md`。P1：`ToolInvoker` 的 `sql` textarea 替换为 TiSQLEditor（CodeMirror 6）自研 Vue 适配组件，`defineAsyncComponent` 懒加载；按数据源方言（PG/MySQL/SQLite）与明暗主题渲染，关键字 + 表名补全复用 `db://<ds>/tables` 资源（最多 2,000 表、截断提示）。P2：新增 `GET /api/v1/datasources/{id}/schema`（`interfaces §52`，数据源级授权、300s 进程缓存、limit≤200/cursor），表名来自 §53 `GET /datasources/{id}/tables`（所有 schema、不含列）；前端解析 FROM/JOIN 引用的表，按 schema 分组经 §52 `tables=` **按需加载列信息**（不再后台全量扫描）；新增「执行当前语句/选中语句」（`getCurStatements`/`getNearbyStatement`）与预检结果**行内诊断**。预检/执行/审计契约不变；P3：SQL 编辑器新增**格式化**（`sql-formatter@15.10.0`，按数据源方言格式化选中/整段 SQL，普通事务可撤销；补全与按需列加载保持不变）；新增**SQL 执行历史**（本地 localStorage，按 tenant/user/datasource 隔离，记录成功/失败，最多 50 条，可查看并一键载入编辑器、不自动执行）；新增**多标签 SQL 草稿**（本地 localStorage，最多 10 个，切页/新增/关闭/重命名/拖拽排序并持久化，query/write 共用同一数据源草稿）。依赖精确锁定 TiSQL 0.0.6/0.0.7 + CM6 peers + sql-formatter（见 `interfaces §15.3`）。
    - **验证**：`cargo fmt/clippy/check` 全绿；`cargo test --workspace` **59 suites / 623 passed / 0 failed**；真 PG16 `db-tests.sh` **149 passed / 0 failed**（`datasource_schema` 5/5：列/分页/跨租户 404/授权 403/missing_schema 400/无池 500/表名目录含非默认 schema）；前端 `pnpm verify` 全绿；定向 Playwright `05/11/26` **9/9 passed**（预检、结果、模板、补全、当前语句、格式化、历史、多标签、跨库列）；真实 SQLite 数据源手工验证列补全返回 `id`/`name`；编辑器懒加载 chunk **537.74 kB min / 172.97 kB gzip**（含 sql-formatter），`vendor` **49.86 kB**；真实 PG（250 表 bulk + s2）验证：打开面板请求 `/tables`（全 schema 表名）+ 1 次 `limit=1`；只输入 `s2.` 即补全出 `t2`（无需先写 `schema.table`）；`FROM bulk.t249` 仅 1 次 `tables=t249` 请求并出现进度，`bulk.t249.` → `c1/c2`；无后台列全量扫描。
    - **跨库补全 e2e（2026-11-30）**：新增 `frontend/e2e/26-sql-completion-db.spec.ts`。SQLite 用例用 Node 内置 `node:sqlite` 自建库文件；MySQL 用例由 `deploy/ci/local-all.sh` 的 e2e 步骤起 `mysql:8.0` 并 seed `mdb_a`/`mdb_b`，经 `E2E_MYSQL_*` 注入（未注入时跳过）。本地实跑 **2/2 passed**；无 MySQL 环境时 **1 passed / 1 skipped**。覆盖：SQLite `main.` → `t_one/t_two`、`t_one.` → `a/b`；MySQL `mdb_b.` → `tb`、`tb.` → `code`。**完整 `local-all` e2e（skip db/security/coverage/image）**：**63 passed / 4 skipped（3.1m）**，含「SQL 格式化」「SQL 执行历史可复用」「多标签切换/持久化/重命名/拖拽排序」与 `26-sql-completion-db` 的 SQLite/MySQL 两条；e2e 结束 PG/MySQL 容器与 server 已清理。
    - **反向**：移除 schema 端点的 `authorize_datasource` ⇒ `cross_tenant_is_404_and_denied_grant_is_403` FAILED（200 ≠ 403）；移除 `tables=` 过滤（传 `&[]`）⇒ `default_schema_returns_tables_and_columns_with_cursor_pages` FAILED；恢复后均通过。
    - **遗留**：表名目录最多 2,000 张表/100 schema；超出截断。AI widget 未做；TiSQL npm 停在 2024 的 0.0.x，已锁版本并保留纯 CodeMirror 6 回退。**上下文交接状态清单见 `docs/sql-editor-plan.md §0`。**

141. **数据源文档 P1（确定性内核，2026-11-30）**：计划书 `docs/datasource-ai-assist-plan.md`，契约 `interfaces.md §54`。新增迁移 `023_datasource_docs.sql`（`datasource_doc_revisions` + `datasource_doc_tables`，单源唯一 `published` / `generating`，数据源删除级联）；`platform-storage` 新增 `DatasourceDocRepo`（状态机、发布归档旧版、表级文档、僵死生成清扫）。`platform-admin` 新增 `/datasources/{id}/docs*`：异步确定性生成、草稿读取/编辑、发布/归档、`/docs/check` 实时指纹对比；生成只调用 `list_schemas` / `inspect_metadata`，不执行 SQL、不读行、不采样；范围上限 100 schema / 2,000 表，正文 16 KiB、概览 256 KiB，单表文档按 `(schema, table)` 寻址。发布/编辑/生成/归档写 `admin_changes`；服务启动时把超过 30 分钟仍 `generating` 的版本标为 `failed`。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **61 suites / 631 passed / 0 failed**（较基线 623 +8）；真 PG16 `db-tests.sh` **28 suites / 156 passed / 0 failed**（新增 `datasource_docs_repo` 2/2、`datasource_docs_http` 5/5，确认未静默 skip）。
    - **反向**：移除 `ensure_read` 的 `authorize_datasource` ⇒ 显式数据源拒绝用例返回 200（原 403 断言变红），恢复后通过；数据库 `one_generating` / `one_published` 约束由存储用例覆盖。
    - **未覆盖**：P1 只有后端，无前端页面、无 MCP `db://<ds>/docs` 资源、无 AI；`/docs/check` 会重新扫描全部可见元数据；未做文档版本自动清理/保留策略；已发布版本不可直接复制为新草稿；`source_fingerprint` 不包含估算行数等易变统计。

142. **数据源文档 P2：MCP 资源 + 前端（2026-12-01）**：契约 `interfaces.md §54.7`。`platform-core` 新增只读 `DocsCatalog` trait（已发布索引/表级正文），`platform-storage::DatasourceDocRepo` 实现；`McpCatalog` 通过 `with_docs(...)` 注入，新增 `db://<ds>/docs`（JSON 索引）与 `db://<ds>/table/<schema>/<table>/doc`（`text/markdown`）模板。只暴露 `published`，`generating/draft/failed/archived` 永不出现；无发布/表不存在 ⇒ 404，跨租户 404，数据源 grant 拒绝 403。`platform-server` 装配文档查询；REST 镜像（`/api/v1/mcp/resources*`）同源。前端新增 `api/datasourceDocs.ts` 与 `DatasourceDocDrawer.vue`：列表行「数据文档」入口、生成并轮询、表清单/正文编辑、保存、发布、`/docs/check` 过期检查；中英 i18n 成对新增；不引入新依赖。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **61 suites / 633 passed / 0 failed**（较 P1 631 +2）；真 PG16 `db-tests.sh` **28 suites / 157 passed / 0 failed**（`datasource_docs_http` 6/6，新增 MCP 镜像：已发布可见、草稿不可见、无文档 404）；`platform-gateway --test rmcp_resources` **3/3**（协议侧 docs/read）；前端 `pnpm verify` 五项全绿；完整 `local-all` e2e **64 passed / 4 skipped（3.1m）**，新增 `27-datasource-docs`：UI 生成→编辑→发布，REST 镜像立即读到编辑内容；首跑两次分别因 popconfirm 选择器与“索引不含正文”的测试断言失败，修正后转绿。
    - **反向**：临时把 `DocsCatalog::published_docs` 改为读取 `latest` ⇒ `mcp_resources_expose_only_published_docs` FAILED（返回草稿 revision）；恢复后通过。
    - **未覆盖 / 已知限制**：`db://<ds>/docs` 索引只含概览与表摘要，正文走表级资源；生成入口暂不支持前端选择 schema/表范围；文档按纯文本编辑展示，未接 Markdown 渲染；AI 增强与掩码建议仍属 P3/P4。

143. **敏感字段掩码建议 P3（规则版，2026-12-01）**：契约 `interfaces.md §55`。新增 `POST /datasources/{id}/mask-suggestions`（`datasource:read`，只读）与 `/mask-suggestions/apply`（`datasource:write`，合并写入本地 `column_masks` + 审计）。规则引擎在 `platform-admin/src/mask_suggestions.rs`：按 token/词边界匹配列名与注释，覆盖密码/密钥/token、证件/银行卡、邮箱/电话、姓名/地址、生日；`token_count`、`username` 不误判；主键默认不建议、注释明确命中才建议。结果按**完全相同列名**聚合，策略取 `null > full > partial`，不同策略命中标记 `conflict`，并返回生效中的 `current_strategy`。上限 500 条建议/20,000 扫描列，扫描范围沿用 100 schema/2,000 表。前端 `ColumnMaskDrawer` 新增「智能建议」：列表展示影响位置/策略/置信度/理由/冲突，用户勾选后显式应用；默认不自动改配置；中英 i18n 成对新增。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **62 suites / 641 passed / 0 failed**（规则单测 4 + HTTP 3 + 路由 1）；真 PG16 `db-tests.sh` **28 suites / 160 passed / 0 failed**（`mask_suggestions` 3/3：只读不写库、同名列聚合、current_strategy、合并应用保留未选中、非法策略/重复列 400、跨租户 404、授权 403）；前端 `pnpm verify` 五项全绿；完整 `local-all` e2e **64 passed / 4 skipped**（新增 `28-mask-suggestions` 通过；`25-totp` 单次 flaky，重试通过，与本批无关）。
    - **反向**：临时把 `apply` 的整体替换替代合并 ⇒ `apply_merges_selected_columns_and_keeps_the_rest` FAILED（email 被覆盖丢失）；恢复后通过。
    - **未覆盖 / 已知限制**：仅确定性规则，无 AI 判断；SQLite 无列注释，注释规则需 PG/MySQL；掩码仍按列名全局生效，无法只作用于单表；建议可能误报/漏报，默认只建议不自动应用；`apply` 只写本地 `column_masks`，不改共享 `mask_policies`。

144. **AI 增强 P4（可选，2026-12-01）**：契约 `interfaces.md §56`。`platform-admin/src/ai.rs` 新增 OpenAI-compatible 客户端与 env 配置（`PLATFORM_AI_ENABLED/BASE_URL/MODEL/API_KEY/TIMEOUT_SECS/MAX_TABLES_PER_RUN/MAX_INPUT_CHARS`），默认关闭；请求/响应不记录 prompt 正文，只传元数据。文档生成 `use_ai=true`：成功写 `generator='ai'`、`model`、`prompt_version='docs-v1'` 并在表正文追加 AI notes；超时/HTTP/非法 JSON 仍落确定性 `draft`，`error` 记 `ai_timeout|ai_http_error|ai_invalid_response`。掩码建议 `use_ai=true`：规则结果保留，只对规则未命中的非主键列请求模型；AI 结果 `source='ai'`、置信度最高 `medium`，失败返回 `ai_error` 且仍 200；绝不自动写库。前端文档抽屉与建议弹窗增加 AI 开关及降级提示；未配置时 `use_ai` 请求统一 409 `ai_not_configured`。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；`cargo test --workspace` **63 suites / 647 passed / 0 failed**（客户端 mock/重试/非法输出 3 + AI HTTP 3 + P3 641）；真 PG16 `db-tests.sh` **29 suites / 163 passed / 0 failed**（`ai_enhancement` 3/3：AI 成功增强、AI 失败仍 draft、未配置 409、AI 建议只补新列且不写库）；前端 `pnpm verify` 五项全绿；完整 `local-all` e2e **65 passed / 4 skipped（3.2m）**。
    - **未覆盖 / 已知限制**：仅平台级 env 配置，无租户级 provider/Key；无真实外部模型 e2e（CI 只打本地 mock）；AI 输出仍可能误判，必须人工审核/应用；不做 prompt/response 留档；文档 AI 失败会在修订 `error` 显示稳定错误码。

145. **结果集精确十进制解码修复（2026-12-01，本地演示时发现）**：PG `numeric` / MySQL `DECIMAL` 列此前在查询结果中恒为 `null`——`pg_value` / `mysql_value` 只尝试整数 / 浮点 / 文本等类型，sqlx 的精确十进制无匹配分支，最终落到 `Null`。
    - **修复**：sqlx 启用 `bigdecimal` 特性；两方言优先按 `BigDecimal` 解码，输出 `normalized()` 的十进制字符串（去多余尾零，跨方言一致：`399.50` → `"399.5"`）。整数 / 浮点 / 布尔 / 文本等既有映射不变。契约见 `interfaces.md §19.1.2`。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `cargo check --workspace --all-targets` 全绿；`cargo test --workspace` **63 suites / 647 passed / 0 failed / 20 ignored**；真容器 PG16 + MySQL 8 各 **1/1**（新增 `numeric_probe` 断言 `399.50`→`"399.5"`、`0.1000`→`"0.1"`）；浏览器 e2e 串行 **65 passed / 4 skipped**。
    - **反向**：临时移除两处 `BigDecimal` 分支 ⇒ PG 与 MySQL 用例均 FAILED（`left: Null, right: String("399.5")`），恢复后转绿。
    - **未覆盖**：`money` / 区间 / 枚举等少见类型；SQLite 的 NUMERIC affinity 本就以 INTEGER/REAL 存储，无需改动。

146. **数据源删除 POST 别名（2026-12-01，Issue #359）**：现场反馈「数据源不可达时删除报 405」。本地用当前版本复现：不可达数据源（端口 1）的 `DELETE /api/v1/datasources/{id}` 仍 **200** 删除成功（级联只依赖元数据库，不探测目标库），重复删除 404——后端没有 405 生成点，405 来自部署链路中**禁用 `DELETE` 方法**的前置代理。
    - **修复**：新增 `POST /api/v1/datasources/{id}/delete` 别名，与 DELETE 完全等价（同 `datasource:write`、同级联清理、同 404）；前端 `dsApi.remove` 改走别名，原 DELETE 保留。契约 `interfaces.md §16.1`（additive）。
    - **验证**：`cargo fmt --all --check` / `clippy --workspace --all-targets -D warnings` / `check --workspace --all-targets` 全绿；真 PG16 `platform-admin --test datasource_http` **7/7**（新增 `post_delete_alias_removes_the_datasource`）；前端 `pnpm verify` 五项全绿。
    - **反向**：移除别名路由 ⇒ 该用例 FAILED（`left: 404, right: 200`），恢复后转绿。
    - **未覆盖**：代理层 405 无法在仓库内复现，别名是兼容手段。

147. **智能掩码建议弹窗固定尺寸（2026-12-01，Issue #359）**：建议结果列表随条数把弹窗撑高、列表本身无固定视口。弹窗保持固定宽度 880，表格设 `scroll={x:820, y:360}`——表体固定高度并在弹窗内滚动，列宽稳定不跳动。前端改动，无契约/后端变更。
    - **验证**：`pnpm verify` 五项全绿；e2e `28-mask-suggestions` 新增断言 `.ant-table-body` 的 `max-height: 360px`（去掉 `scroll.y` 即变红）。
    - **未覆盖**：极小屏下的弹窗自适应（沿用 AntD 默认）。

148. **独立 SQL 编辑器 P1a（只读，2026-12-01，Issue #359 / 计划 §2）**：左侧菜单新增 `/sql-editor`。数据源下拉（深链 `?ds=` 自动选中）+ 复用 `SchemaBrowser` 的库表树/结构、复用 `components/SqlEditor`（TiSQLEditor + `useSqlSchema` 按需列补全）、只读预检标签与行内诊断、`<ds>_execute_query` 执行与结果表格（复制）、执行历史（localStorage `utils/sqlHistory`，一键载入）。
    - **复用接口**：§53 表名目录、§52 列元数据、§8.1 预检、§15 工具调用镜像；结果截断/游标沿用 §19.1；**无新增 wire 端点**，契约 §15.4（UI 约定）。
    - **验证**：`pnpm verify` 五项全绿（format/lint/stylelint/type-check/build）；e2e `29-sql-editor` **1 passed（3.6s）**（选源 → 预检通过 → 执行 → 结果 alpha/beta → 历史记录）。
    - **未覆盖**：多标签草稿与「执行选中语句」（P1b）；写工具模式（P2，需 §20 四重门）；表结构交互沿用 SchemaBrowser 的单击选择（未单独做双击手势）。

149. **掩码建议增强 + 策略集保存（2026-12-01，Issue #359 第 3 条）**：建议弹窗按**置信度排序**（high → medium，同级按列名）；每行策略**可编辑**，应用到本地 `column_masks` 与保存策略集均以编辑后的策略为准；新增「**保存为策略集**」：命名 → `POST /mask-policies`，可选立即绑定（默认勾选，`PUT /datasources/{id}/mask-policy`）。复用 §37/§55，**无新契约**。
    - **验证**：`pnpm verify` 五项全绿；e2e `28-mask-suggestions` **2 passed（9.2s）**：UI 顺序与 API 期望排序一致；email 改为「置空」后策略集规则为 `null`；策略集创建成功并完成绑定；原有「勾选应用」用例不回归。
    - **未覆盖**：策略集独立管理页（沿用 §37 API，现有绑定下拉）；同名策略集 409 仅由后端返回提示。

150. **AI 会话工作台契约冻结（2026-12-01，Issue #359 / 计划 §3，docs-only）**：`interfaces.md §57` 冻结——开关（`ai.session_enabled` 缺省 false、`ai.allow_data_tools` 缺省 false）、存储（迁移 `024_ai_sessions.sql`：sessions/messages/tool_calls/prompt_templates）、端点（会话 CRUD + SSE 消息 + 提示词模板）、SSE 事件（delta/tool_call/tool_result/error/done）、默认仅元数据工具集（`execute_statement` 永不开放）、以调用者身份执行并沿用审计/配额、会话归属与限额、非目标。错误沿用 §56 的 HTTP+消息前缀口径，**不新增 §45.2 业务码**。
    - **验证（文档 PR）**：`git diff --check` 无空白错误；新增小节 `§57.1–§57.8` 齐全；§56 `use_ai` 契约未改；引用路径（计划书 §3）存在。
    - **下一步**：迁移 + 后端骨架（会话存储 / SSE / 工具编排）→ 前端会话工作台。

151. **AI 会话后端切片 1：配置 + 迁移 + 存储（2026-12-01，Issue #359 / §57）**：新增 `AiConfig`（`session_enabled` / `allow_data_tools`，缺省 false；env `PLATFORM_AI_SESSION_ENABLED` / `PLATFORM_AI_ALLOW_DATA_TOOLS`，拼错拒绝启动），`config/default.yaml` 增加 `ai:` 段；迁移 `024_ai_sessions.sql` 四表（sessions / messages / tool_calls / prompt_templates，含 CHECK 与唯一约束）；`platform-storage::AiSessionRepo`（会话按 `tenant_id + user_id` 归属、消息 `seq` 递增、工具调用记录、模板 CRUD + 同名 409 + `version+1`），`Storage::ai_sessions()` 暴露。
    - **验证**：`cargo fmt/clippy --all-targets -D warnings/check` 全绿；`cargo test --workspace` **64 suites / 652 passed / 0 failed / 20 ignored**；真 PG16 `platform-storage --test ai_sessions_repo` **4/4**（他人不可见、消息序号、工具调用回读、模板租户隔离/唯一/版本）；`deploy/ci/db-tests.sh` 增加该套件，`bash -n` 通过。
    - **反向**：去掉 `get` 的 `user_id` 过滤 ⇒ 归属用例 FAILED（他人可见），恢复后通过。
    - **未覆盖**：HTTP 端点、SSE、工具编排、前端工作台（后续 PR）。

152. **AI 会话 HTTP 切片：会话 CRUD + 提示词模板（2026-12-01，Issue #359 / §57）**：`platform-admin` 新增 `/api/v1/ai/sessions`（GET/POST、GET/DELETE `{id}`）与 `/api/v1/ai/prompt-templates`（GET/POST、PUT/DELETE `{id}`），路由表与注册测试同步；`AdminState::with_ai_sessions` 接线 `ai.session_enabled` / `ai.allow_data_tools`。
    - **语义**：开关关闭或无 repo ⇒ 404 `ai_session_disabled`；会话按 `tenant + user` 隔离（他人 / 跨租户 404 `ai_session_not_found`）；上限 50 个会话（409 `ai_session_limit_reached`）；上下文表 ≤50 且 ≤64 KiB（400 `ai_context_too_large`）、标题 ≤200；内置模板 `builtin:default` / `builtin:schema-review` 只读（改/删 409 `ai_prompt_template_builtin`），租户模板同名 409、更新 `version+1`；权限：会话 `tool:call`、模板 `settings:manage`。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 658 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **5/5**（开关 404、归属隔离、上下文校验/上限、会话上限、模板 CRUD/内置/重名）；`db-tests.sh` 增加该套件。
    - **未覆盖**：SSE 消息端点与工具编排；前端工作台（下一 PR）。

153. **AI 会话 SSE 消息端点与工具编排（2026-12-01，Issue #359 / §57.4–§57.5）**：新增 `POST /api/v1/ai/sessions/{id}/messages`（SSE：`delta` / `tool_call` / `tool_result` / `error` / `done`）。`AiChatBackend` 抽象（生产 `AiClient` 走 OpenAI tools 协议，测试注入脚本后端），`AiClient::from_env` 接入 `AdminState::with_ai_backend`（未配置 ⇒ 409 `ai_not_configured`）。
    - **语义**：会话归属 / 消息数 ≤200 / 输入长度按 `PLATFORM_AI_MAX_INPUT_CHARS` 校验；默认工具集仅元数据（`execute_query` / `sample_data` 需 `ai.allow_data_tools`，`execute_statement` 永不开放）；工具以调用者身份经 `McpRouter::dispatch` 执行（租户/授权/QPS/配额/审计沿用），结果截断 4096 后记录并回填模型；单条消息最多 8 次工具调用（超限发 `error ai_tool_call_limit`）；工具被拒（403）记为 `denied` 并继续；助手回复落库后发 `delta` + `done`。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 663 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **7/7**（新增：未配置 409、SSE 流转与落库断言）；`select_tools` 单测 **3/3**（默认仅元数据、数据工具需开关、写工具恒排除）。
    - **未覆盖**：上游模型 token 级流式（当前上游一次性返回，下游以单个 `delta` 事件下发）；§54 文档正文自动注入（当前仅会话 context 快照）；前端工作台。

154. **AI 会话前端工作台 P1（2026-12-01，Issue #359 / §57）**：左侧菜单「AI 助手」→ `/ai`：会话列表（新建/删除）、上下文数据源多选、提示词模板选择（内置 + 租户）、消息区（用户/AI 气泡）、工具调用事件行、SSE 流式渲染（fetch + `ReadableStream` 解析 `delta` / `tool_call` / `tool_result` / `error` / `done`）、错误展示；`api/ai.ts` 封装会话/模板与流式请求。
    - **验证**：`pnpm verify` 五项全绿；e2e `30-ai-sessions` **1 passed（3.3s）**（新建 → 选中 → 删除；AI 关闭环境自动 skip）；SSE 语义由后端真库 `ai_sessions_http` **7/7** 覆盖。
    - **未覆盖**：浏览器侧流式对话 e2e（需可控模型桩）；提示词模板管理页；上下文表级选择；上游 token 级流式。

155. **独立 SQL 编辑器 P1b：多标签草稿与执行当前语句（2026-12-01，Issue #359 / 计划 §2）**：编辑器新增本地多标签（新建/切换/关闭/重命名，复用 `utils/sqlTabs` 按 tenant/user/ds 持久化，刷新恢复，上限 10）；新增「执行当前语句」（编辑器 `statement` 事件，选区优先、否则光标所在语句，执行前同步到编辑器）；e2e `29-sql-editor` 扩展（新增标签 → 刷新仍 2 个 → run-current 可用）。
    - **验证**：`pnpm verify` 五项全绿；e2e `29-sql-editor` **1 passed（4.2s）**。

156. **AI 工作台：提示词模板管理 + 表级上下文（2026-12-01，Issue #359 / 计划 §3）**：`/ai` 新增「模板管理」抽屉（列表 / 新建 / 编辑 / 删除；内置模板只读，租户模板同名 409 由后端提示）；创建会话时除数据源外可勾选上下文表（按所选数据源读取 §53 目录并写入 `context.tables`）；会话区展示上下文标签（数据源 + 表）。
    - **验证**：`pnpm verify` 五项全绿；e2e `30-ai-sessions` **2 passed（7.2s）**（会话 CRUD + 模板 CRUD；AI 未启用环境自动 skip）。
    - **未覆盖**：浏览器流式对话 e2e（需模型桩）；模板变量/预览；会话内修改上下文（§57 无 PATCH）。

157. **AI 上下文可见性校验 + §54 文档正文注入（2026-12-01，Issue #359 / §57.3、§57.5）**：会话创建与每次消息前校验 `context.datasource_ids` 仍属调用者（不存在 / 他租户 / 超出授权 ⇒ 404 `datasource_not_found`）；组装 system prompt 时注入所选数据源的**已发布文档**（每源概览 ≤4 KiB、表摘要每条 ≤300 字符、单次总量 ≤12 KiB、最多 5 源），只含元数据、不读行。
    - **验证**：fmt/clippy 全绿；`cargo test --workspace` **65 suites / 665 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **9/9**（新增：上下文不存在 / 他租户 404；已发布文档 OVERVIEW/SUMMARY 进入 system prompt）。
    - **未覆盖**：表级文档正文（仅摘要）；文档注入的 token 预算细化（按字节封顶）；浏览器流式 e2e。

158. **上游 token 级流式（2026-12-01，Issue #359 / §57.4）**：`AiChatBackend::complete_stream`（默认实现回退为「整段单 delta」，脚本后端无需改动）；`AiClient` 以 `stream:true` 调 provider，解析 SSE：文本增量实时经 `delta` 事件下发，`tool_calls` 按 `index` 分片聚合为完整调用；`reqwest` 增加 `stream` 特性；编排层去掉末尾整段 delta（改为真实增量）。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 666 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **10/10**（新增 StreamingBackend：两段 delta 顺序下发、最终消息拼接为 `hello`）。
    - **未覆盖**：provider 非 SSE/异常帧的容错（未知字段忽略，解析失败按 `ai_invalid_response`）；浏览器流式 e2e。

159. **AI 上下文表级文档正文注入（2026-12-01，Issue #359 / §57.5）**：`context.tables` 选中的表若存在已发布文档，正文（`content_md`，单表 ≤4 KiB、最多 10 张表）随数据源概览一起注入 system prompt；总预算仍 ≤12 KiB，只含元数据。
    - **验证**：fmt/clippy 全绿；`cargo test --workspace` **65 suites / 666 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **10/10**（文档用例新增 `TABLE-BODY-MARKER` 断言）。
    - **未覆盖**：表文档正文的 token 预算细化（按字节封顶）；浏览器流式 e2e。

160. **AI 浏览器侧 SSE 渲染 e2e（2026-12-01，Issue #359 / §57.4）**：`30-ai-sessions` 新增用例，用 Playwright `page.route` 拦截消息 POST 返回 `text/event-stream`（两段 `delta` + `done`）与会话 GET，断言前端 `fetch + ReadableStream` 解析后渲染出 `hello`；无需真实模型或后端改动。
    - **验证**：`30-ai-sessions` **3 passed（10.0s）**（会话 CRUD、模板 CRUD、SSE 渲染）。
    - **说明**：该用例覆盖浏览器解析与渲染；真实上游 token 流式由后端真库用例（#374）覆盖。

161. **AI 写工具审批（后端，2026-12-01，Issue #359 / §57.5.1）**：新增部署开关 `ai.allow_write_tools`（YAML + `PLATFORM_AI_ALLOW_WRITE_TOOLS`，缺省 false）与消息字段 `approve_write_tools`；两者同时为 true 才把 `<ds>_execute_statement` 加入 AI 工具集，执行时仍逐一复核 §20 四重门。`select_tools` 增加写工具参数、`AiMessageRequest` 增加审批字段、`AdminState::with_ai_write_tools` 接线。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 668 passed / 0 failed / 20 ignored**；真 PG16 `ai_sessions_http` **11/11**（新增：部署开 + 审批关 ⇒ 工具不可见；两者开 ⇒ 出现；部署关 + 审批开 ⇒ 仍不可见）；`select_tools` 单测新增双层门用例。
    - **未覆盖**：真实写执行端到端（需全局写开关 + 可写数据源 + 策略，留给部署侧演练）。

162. **AI 写工具前端审批（2026-12-01，Issue #359 / §57.5.1）**：`/ai` 新增「允许写操作（危险）」勾选（默认关）；发送前必须通过 `Modal.confirm` 危险确认，取消则不发请求；确认后请求携带 `approve_write_tools=true`。`api/ai.ts::streamMessage` 支持该字段。
    - **验证**：`pnpm verify` 五项全绿；e2e `30-ai-sessions` **4 passed（13.6s）**——新增：勾选后取消确认 ⇒ 零请求；再次发送并确认 ⇒ 请求体 `approve_write_tools=true`。
    - **未覆盖**：真实写执行端到端（部署侧四重门演练）。

163. **独立 SQL 编辑器写模式（2026-12-01，Issue #359 / 计划 §5 可选项）**：数据源 `write_enabled && !readonly` 时显示「写」开关；开启后隐藏只读预检并显示危险提示，执行改走 `<ds>_execute_statement`（`confirm: true`），历史记录同步工具名；写结果以 JSON 展示。仍受 §20 四重门与服务端授权约束。
    - **验证**：`pnpm verify` 五项全绿；e2e `29-sql-editor` **1 passed（5.2s）**（只读源无开关；可写源显示开关，开启后危险提示出现且预检标签消失）。
    - **未覆盖**：真实写执行端到端（本地全局写开关关闭时工具不存在）；写结果表格化（当前 JSON）。

164. **AI 上下文失效前端提示（2026-12-01，Issue #359 / §57.3）**：选中会话时并发校验 `context.datasource_ids` 的可见性（复用 `GET /datasources/{id}`）；不可见者显示 warning 提示并标红上下文标签，注明发送会被服务端拒绝。
    - **验证**：`pnpm verify` 五项全绿；e2e `30-ai-sessions` **5 passed（16.3s）**——新增：创建引用某数据源的会话后删除该源，重开会话出现失效提示并包含该 id。
    - **未覆盖**：表级上下文失效检测（服务端以数据源可见性为主；表不存在时 AI 工具调用会自然报错）。

165. **MCP Skill 1.1.3（2026-12-01）**：`frontend/src/assets/mcp-skill.md` 升级至 1.1.3——新增「结果值类型」说明（**精确十进制为字符串**，需后端含 2026-12-01 修复）；资源列表补 `db://<ds>/docs`（已发布索引）与 `db://<ds>/table/<schema>/<table>/doc`（v0.0.13+）；版本要求逐条标注。
    - **验证**：随全量本地 CI 的 frontend `pnpm verify`（`?raw` 资产参与构建）；无契约/接口变更。

166. **发布前依赖安全修复（2026-12-01）**：`cargo audit` 新出现 4 个漏洞，发布前收口：
    - `url 2.5.8 → 2.5.9`（RUSTSEC-2026-0592，dev 链 bollard/testcontainers）；
    - `curve25519-dalek 5.0.0 → 5.1.0`（RUSTSEC-2026-0620，russh/ed25519-dalek 3 链）；
    - `curve25519-dalek 4.1.3`（jsonwebtoken 11 链）**无法修复**：jsonwebtoken 12 需 `rsa ^0.10` 稳定版，与 russh `=0.10.0-rc.18` 冲突；本仓令牌只用 HS256、EdDSA 不可达 → `audit.toml` 登记并注明复核条件；
    - `kube-client 4.2.0`（RUSTSEC-2026-0600，仅 `openssl-tls` 特性）：4.x 无 4.2.1，升 5.x 属大版本；本仓 `kube` 仅启用 client/runtime（rustls 路径）→ `audit.toml` 登记。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 668 passed**；`cargo audit` **0 漏洞**（6 allowed warnings）。
    - **未覆盖**：kube 5 / jsonwebtoken 12 的跨大版本升级（待上游解除 rsa pin）。

167. **v0.0.14 本地发布（2026-12-01）**：全量本地 CI **ALL PASS** 后按 runbook 本地发布。
    - **CI（`deploy/ci/local-all.sh`，日志 `.ci-local/20261201T043626Z/`）**：backend 65 suites / 668 passed；db-tests 真 PG16；frontend `pnpm verify`；e2e **67 passed / 9 skipped**；security `cargo audit` 0 漏洞 + `trivy fs` clean；coverage 55.50%（非阻断）；image 构建 271s。
    - **发布**：版本对齐 v0.0.14（release PR #386，合并后自动打 tag `v0.0.14` → `1ed1918`）；本地 amd64 构建直推 `<image>:v0.0.14-amd64`（digest `sha256:3e5bd2f3…`），trivy（HIGH/CRITICAL、`--ignore-unfixed`）**0 vulnerabilities**；合成 `v0.0.14` / `latest`（digest `sha256:b07ef8ef…`，`linux/amd64`）。
    - **沿途修复**：`cargo audit` 4 条新 advisory 收口（#384，可修两项升级、两项登记豁免）；`12-debug` Skill 断言改正则（#383）；运行镜像 `libzstd1` 安全升级 + `.dockerignore` 排除本地 CI 产物（#385，构建上下文此前达 28G）。
    - **未覆盖**：arm64 由 `tag_push` 多架构流水线补充（本地发布按决定仅 amd64）；真集群拉取未验证。

168. **AI 助手部署开关（2026-12-01）**：现场升级 v0.0.14 后打开 AI 助手报 **404 `ai_session_disabled`**——按 §57.1 默认关闭且部署未注入开关。补齐部署入口：
    - `.env.example`：新增 `PLATFORM_AI_SESSION_ENABLED`（默认 false）与模型/数据工具/写工具变量注释；
    - `README`：环境变量表补 AI 四项，并注明 compose（`.env` + `docker compose up -d` 重建）与 Helm（`config.ai.session_enabled` + `extraEnv`）的启用方式；
    - Helm：`values.yaml` 新增 `extraEnv`（示例含 `PLATFORM_AI_*` 与 `secretKeyRef`），`deployment.yaml` 原样渲染。
    - **验证**：`git diff --check`；`docker compose config` 通过；`helm template`（带 extraEnv 覆盖）渲染出 `PLATFORM_AI_SESSION_ENABLED`/`PLATFORM_AI_ENABLED`。
    - **未覆盖**：真集群 rollout；仅开启会话时对话仍返回 409 `ai_not_configured`（需配置模型）。

169. **推理 / 思考模型兼容（2026-12-01，现场需求 / §57 增补）**：provider 的 `delta.reasoning_content`（DeepSeek）与 `delta.reasoning`（OpenRouter 等）以新增 **`reasoning`** SSE 事件透传（仅展示、**不落库**）；前端在助手消息区折叠展示「思考过程」。请求参数化：`PLATFORM_AI_REASONING_EFFORT`（`low|medium|high|minimal`）透传 `reasoning_effort`；`PLATFORM_AI_SEND_TEMPERATURE=false` 时省略 `temperature`（部分推理模型拒绝该参数）。契约 §57.1 / §57.4 增补。
    - **验证**：fmt/clippy/check 全绿；`cargo test --workspace` **65 suites / 669 passed**；真 PG16 `ai_sessions_http` **11/11**（SSE 用例新增 `reasoning` 事件断言）；前端 `pnpm verify` 全绿；e2e `30-ai-sessions` **5 passed**（含思考过程折叠展示）。
    - **未覆盖**：真实推理模型联调（以脚本/mock 桩验证字段透传）；推理内容按契约不入库、历史回放不出现。

170. **v0.0.15 本地发布（2026-12-01）**：在 v0.0.14 基础上纳入 #388（AI 助手部署开关）与 #389（推理/思考模型兼容）。
    - **发布**：版本对齐 v0.0.15（release PR #390，合并后自动 tag `v0.0.15`）；本地 amd64 构建直推 `app:v0.0.15-amd64`（digest `sha256:2160f644…`），trivy（HIGH/CRITICAL）**0 vulnerabilities**；合成 `v0.0.15` / `latest`（digest `sha256:f0a5d0a0…`，`linux/amd64`）。
    - **验证**：`release-check` OK；#389 矩阵（workspace 65/669、真 PG16 11/11、前端 verify、e2e 30 5/5）；本地链路复测 mock：`tool_call → tool_result → reasoning → delta`，`gateway_status.build_version=0.0.15`。
    - **未覆盖**：arm64 多架构（本次按决定仅 amd64）；真集群拉取。

171. **`.env.example` AI 变量去重（2026-12-01）**：核实 §56「可选 AI 增强」与 §57「AI 助手」共用同一 `AiConfig`（`platform-admin/src/ai.rs` 读取模型连接变量；`platform-server/src/config.rs` 仅补会话/工具开关），原文两段重复列了 `PLATFORM_AI_ENABLED/BASE_URL/MODEL/API_KEY`。合并为单一「AI 模型连接（§56/§57 共用）」块（含推理参数），§57 段仅保留会话开关与工具白名单。
    - **验证**：`grep` 确认每个 `PLATFORM_AI_*` 在示例中仅出现一次；`git diff --check` 通过。

172. **智能脱敏超时根治（2026-12-01）**：核实三层限制——前端 axios **30s** 硬编码、AI 调用默认 **60s**、nginx `/api` 默认 **60s**；大库扫描（≤2,000 表 / 20,000 列）叠加 `use_ai` 时最先撞前端 30s。
    - **修复**：`mask-suggestions` 请求超时独立放宽到 **120s**（`VITE_MASK_SUGGEST_TIMEOUT_MS` 可覆盖）；`deploy/nginx.allinone.conf` 与 `frontend/nginx.conf` 的 `/api/` 显式 `proxy_read_timeout/proxy_send_timeout 120s`；建议面板新增「扫描范围」（schema / 表多选，留空=全部）。
    - **验证**：`pnpm verify` 全绿；e2e `28-mask-suggestions` **2 passed**（新增选中 `main` schema 的筛选路径）；`nginx -t`（allinone 与前端配置）通过；后端无变更、无契约变更。
    - **说明**：AI 侧超时仍由 `PLATFORM_AI_TIMEOUT_SECS` 控制（默认 60s，≤300），AI 失败仅降级 `ai_error`。

173. **数据源文档抽屉排版（2026-12-01）**：多表时表格把「发布」按钮顶到抽屉最底部，必须滚到底才能操作。
    - **修复**：`DatasourceDocDrawer.vue` 将「发布」移入 `a-drawer` 的 `#footer`（仅草稿态渲染，按钮常驻抽屉底部、不随内容滚走）；抽屉内容区仍是单一滚动条，表格多时在 body 内滚动。
    - **验证**：`pnpm verify` 全绿（EXIT=0）；e2e `27-datasource-docs` **2 passed**——新增反向用例「多表文档：发布按钮常驻抽屉底部，内容区单一滚动条滚动」，修复前按钮 y≈1858 超出抽屉可视区而 FAIL，修复后 PASS 且滚动前后按钮位置不变。后端与契约无变更。

174. **AI 助手空会话排版（2026-12-01）**：未选/删除会话时右侧仍显示输入框和发送设置，用户会误判「为什么发不出去」。
    - **修复**：`frontend/src/views/ai/index.vue` 在 `!active` 时隐藏消息区、输入框、发送按钮及模板选择/工具开关，改为空状态（「选择或新建一个会话」+「新建会话」按钮）；仅选中会话后渲染完整会话区。删除当前会话后自动回到该空状态。
    - **验证**：反向用例先在旧 UI 跑红（`ai-no-session` 不存在）→ `pnpm verify` **EXIT=0**；e2e `30-ai-sessions` **5 passed**（首例新增「未选会话无输入框、无模板选择」断言）。后端与契约无变更。

175. **SQL 编辑器 Schema 浏览器滚动与表结构弹窗（2026-12-01）**：左侧 Schema 浏览器表多时把整页撑长，表结构又在窄列内展开，页面高度不可控。
    - **修复**：`SchemaBrowser` 新增可选属性 `tree-max-height`（树/搜索结果区域内部滚动）与 `table-modal`（表结构改弹窗查看），默认行为不变（MCP 工具页保持卡片内展开）；结构区抽为 `SchemaBrowser/TableStructure.vue` 复用。SQL 编辑器传入 `table-modal` + `tree-max-height="calc(100vh - 360px)"`；弹窗 `body` `maxHeight: 60vh; overflow: auto`，列多时在弹窗内滚动。
    - **验证**：反向用例临时去掉两个属性即 FAIL（内部滚动高度 `0`，弹窗不出现）；恢复后 e2e `29-sql-editor` **2 passed**；`pnpm verify` **EXIT=0**；截图确认 40 表时树内滚动、40 列时弹窗内滚动。后端与契约无变更。

176. **MCP 工具页 Schema 浏览器与 SQL 编辑器对齐（2026-12-01）**：MCP 工具页仍为「表多撑长页面 + 表结构窄列内展开」。
    - **修复**：`frontend/src/views/mcp-tools/index.vue` 同样启用 `table-modal` 与 `tree-max-height="420px"`，两处 Schema 浏览器体验一致；共享组件本身无改动。
    - **验证**：反向用例先在未启用属性的页面上 FAIL（内部滚动高度 `0`），恢复后 e2e `04-mcp-tools` **2 passed**；`pnpm verify` **EXIT=0**；截图确认树内滚动与结构弹窗。后端与契约无变更。

177. **v0.0.16 本地发布（2026-12-01）**：在 v0.0.15 基础上纳入四处 UI 修复（#394 文档抽屉按钮固定、#395 AI 助手空会话状态、#396 SQL 编辑器 Schema 浏览器滚动/结构弹窗、#397 MCP 工具页对齐）。
    - **发布**：版本对齐 v0.0.16（release PR #398，合并后自动 tag `v0.0.16` → `09a3bfa`）；本地 amd64 构建直推 `app:v0.0.16-amd64`（digest `sha256:86ce8be8…`），trivy（HIGH/CRITICAL、`--ignore-unfixed`）**0 vulnerabilities**；合成 `v0.0.16` / `latest`（digest `sha256:94f33eab…`，仅 `linux/amd64`）。镜像内 `platform-cli --version` = `0.0.16`。
    - **验证**：`release-check` OK；四处修复的前端 `pnpm verify` 与 e2e（`27` 2/2、`30` 5/5、`29` 2/2、`04` 2/2）均通过；回滚点：发布前 `latest` digest `sha256:01269687…`。
    - **未覆盖**：arm64 多架构（本次按决定仅 amd64）；真集群拉取。

## 8. 配置与环境变量

`config/default.yaml` 为默认配置；支持环境变量覆盖（详见 `docs/interfaces.md §7`）：

| 变量 | 作用 |
|---|---|
| `DATABASE_URL` | 平台元数据库（覆盖 YAML 中 `database.url`） |
| `PLATFORM_JWT_SECRET` | JWT 签名密钥，**必填**（缺失 fail-fast） |
| `PLATFORM_MASTER_KEY` | **数据源凭证加密主密钥，必填**：base64 编码的 32 字节（AES-256-GCM）。缺失 / base64 非法 / 解码后 ≠ 32B 时**拒绝启动**（`CredentialCipher::from_env`，见 `platform-server/src/main.rs`）。生成：`openssl rand -base64 32`。**一旦更换，已入库密文将无法解密**（轮换见 interfaces §9.5）。 |
| `PLATFORM_MASTER_KEY_FILE` | 主密钥的备选**文件**来源（编排系统挂载 secret 文件）。**已支持**（A1，2026-10-15）：文件内容 `trim` 后按 base64 解码须恰好 32B；来源优先级 `KEY`（非空）→ `FILE`（见 interfaces §9.1）。 |
| `PLATFORM_MASTER_KEY_OLD` / `PLATFORM_MASTER_KEY_OLD_FILE` | 轮换 CLI 的**旧钥**来源（仅 `credential reencrypt` 使用；服务运行不需要）。 |
| `PLATFORM_ALLOW_SCHEMA_AHEAD` | **逃生开关（缺省关闭）**：库里有本二进制不认识的迁移时默认**拒绝启动**并打印版本号；置 `1` 后改为告警并继续（§19.2 / C2，2026-10-28）。 |
| `PLATFORM_REPLAY_USERNAME` / `PLATFORM_REPLAY_PASSWORD` | `platform-cli replay run` / `replay capture` 使用的回放账号（仅 CLI；服务运行不需要，§28）。 |
| `PLATFORM_SKIP_MIGRATE` | **跳过启动迁移（可选，缺省关闭）**：`1` / `true` 时不再在启动时跑迁移与默认租户种子，改由 `platform-cli db migrate`（Helm pre-install/pre-upgrade Job）前置完成；启动时仍校验 `_sqlx_migrations`，落后即拒绝启动（CI5b-3，2026-10-27）。契约见 `interfaces.md §7`。 |
| `PLATFORM_MASTER_KEY_VERSION` | **密钥代次（可选，缺省 1）**：声明 `PLATFORM_MASTER_KEY(_FILE)` 对应的 `key_version`，写入新密文并参与解密校验（BE5，2026-10-27）。轮换到 v2 后运行实例必须设为 `2`，否则永远解不出 v2 密文（§9.5.1 自愈失效）。非正整数 ⇒ 启动失败。 |
| `PLATFORM_SERVER_ADDR` / `PLATFORM_MCP_HTTP_ADDR` / `PLATFORM_STATS_ADDR` | 三个监听地址 |
| `PLATFORM_BOOTSTRAP_ADMIN_USERNAME` / `PLATFORM_BOOTSTRAP_ADMIN_PASSWORD` | 首个管理员引导（可选） |
| `RUST_LOG` | 日志级别（如 `debug`） |
| `PLATFORM_AI_*` | 可选 AI 增强（§56）：`ENABLED` 默认关闭，另有 `BASE_URL` / `MODEL` / `API_KEY` / `TIMEOUT_SECS` / `MAX_TABLES_PER_RUN` / `MAX_INPUT_CHARS`；未配置时 `use_ai` 返回 409，详见 `.env.example`。 |
| `PLATFORM_ALLOW_INLINE_CREDENTIALS` | 允许 inline 明文凭证（仅本地测试，默认 `false`） |
| `audit.*`（`config/default.yaml`，YAML 键，无专门环境变量覆盖） | 审计保留/归档：`retention_days`（0=永久，默认）、`cleanup_interval_secs`（0=关闭清理，默认 `3600`）、`archive_dir`（非空=删除前导出 CSV）、`enabled`。**运行时已装配（t18，2026-10-15）**，见 §7.6；契约见 `interfaces.md §17`。 |
| 任意数据源凭证变量 | 写进 `.env`，compose 会注入容器，供「env」型凭证解析 |

---

## 9. 快速开始

```bash
cp .env.example .env      # 设置 JWT_SECRET（必填）；可设 BOOTSTRAP_ADMIN_PASSWORD 自动建管理员
docker compose up -d      # 拉取多架构制品镜像 + PostgreSQL
# 打开 http://localhost:8080 ，用 admin / <BOOTSTRAP_ADMIN_PASSWORD> 登录
```

随后在「数据源管理」新增数据源（SQLite 填文件路径即可；PG/MySQL 填连接信息 + 凭证变量名），在「MCP 工具」页试调；Agent 侧通过 `http://<host>:8080/mcp` 使用同名工具。

本地源码开发见 `README.md` 的「B. 本地源码运行 / C. 本地源码编排」。
