# 冻结接口约定 v1（跨 crate / 前后端共同遵守）

> 由「根据开发文件进行开发」维护。任何一方要改动，先在群里提出并在此更新。
> 规格书：`docs/dev-spec-v1.1.md`；契约库：`backend/crates/platform-core`（已冻结）。

## 1. HTTP 统一响应 envelope

- 成功：HTTP 200
  ```json
  { "code": 0, "data": <any>, "message": "ok" }
  ```
- 失败：HTTP `<status>`（由 `PlatformError::http_status()` 决定）
  ```json
  { "code": <status>, "data": null, "message": "<PlatformError 的 Display>" }
  ```
  即 `code = PlatformError::api_code()`，非 0 代表业务错误。前端 `request.ts` 只在 `code === 0` 时返回 `data`，否则 `message.error(message)`；HTTP 401 清 token 跳登录，403 提示无权限。

## 2. 分页约定（BE-10 / 所有列表端点）

- 请求 query：`page`（1 基，默认 1）、`page_size`（默认 20，上限 100），再加上各端点自己的筛选参数。
  - `GET /api/v1/datasources?type=&status=&keyword=`
  - `GET /api/v1/audit/logs?page=&page_size=&from=&to=&tool=&status=`
- 响应 `data` 形状统一为：
  ```json
  { "items": [ ... ], "total": 123, "page": 1, "page_size": 20 }
  ```
  前端 `PageResult<T> = { items: T[]; total: number; page: number; page_size: number }`。

**分层约定（2026-10-14 冻结）**：
- **存储层（platform-storage）** 只用 `limit`/`offset` + `Page<T> { items, total }`（贴近 SQL，已按此实现，不要再改）。
- **HTTP 层（platform-admin）** 暴露 `page`/`page_size`，自行换算 `limit = page_size`、`offset = (page-1)*page_size`，并在响应里补 `page`/`page_size`。
- 即：`DataSourceFilter`/`AuditQuery` 用 `limit/offset`；envelope 用 `{items,total,page,page_size}`。

## 3. 导出

- `GET /api/v1/audit/logs/export`：返回 `Content-Type: text/csv`，`Content-Disposition: attachment`，**不是** envelope；前端用 `responseType:'blob'` 下载。

## 4. 登录

- `POST /api/v1/auth/login` 请求 `{ "username": "...", "password": "..." }`
- 成功 `data`：
  ```json
  { "token": "<JWT>", "role": "admin|operator|viewer", "tenant_id": "<id>", "expires_at": 1710000000 }
  ```
  `expires_at` 为 Unix 秒。

## 5. 端点归属

- `GET /api/v1/health` 归 **BE-17（platform-server 组装时挂载）**，BE-10 不重复注册。契约：`{"code":0,"data":{"status":"ok"}}`。

## 5.1 settings 未知 key

- `SettingsRepo::set` 对非白名单 key 返回 `Err(PlatformError::Config)`。
- **admin 必须先用 `is_managed_key` / `MANAGED_KEYS` 校验**，非法 key 直接返回 **HTTP 400**；不要依赖把 `Config` 映射成 400（`PlatformError::Config` 默认 http_status 是 500）。
- 当前 `MANAGED_KEYS` = `rate_limit.global_qps`、`rate_limit.per_datasource_qps`、`audit.enabled`、`ui.theme`（与 FE-12 写入的 key 一致）。

## 5.2 `GET /api/v1/auth/userinfo`（BE-10 补充端点，2026-10-14 冻结）

规格书 §BE-10 路由表未列出，但 SPA 基于 token 会话，刷新页面需要重新取用户信息，故增设：

- `GET /api/v1/auth/userinfo` → `data`: `{ "username": "...", "role": "admin|operator|viewer", "tenant_id": "...", "datasource_ids": ["..."] }`
- 认证同其它端点（Bearer JWT）；数据来自 `TenantContext`。

## 6. 运行端口

- `3000` 管理 API（`/api/v1/*`，platform-admin 挂载）
- `3001` MCP Streamable HTTP（rust-mcp-sdk 内置服务器）
- `127.0.0.1:15020` Prometheus `/metrics`，指标前缀 `platform_`

## 6.1 MCP 协议版本限制（2026-10-14 实测，重要）

`rust-mcp-sdk` 2.0 实际**只支持草稿协议 `2026-07-28`（SEP-2575）**，实测：
- 协议版本 `2024-11-05 / 2025-03-26 / 2025-06-18 / 2025-11-25` → `400 -32022 Unsupported protocol version`，`supported` 只有 `["2026-07-28"]`。
- 该版本**没有 `initialize`**：用 `initialize` 会得到 `404 -32601 No handler is implemented for custom requests`；握手方法是 **`server/discover`**（返回 `capabilities` + `serverInfo` + `supportedVersions`）。
- 每个请求必须带 `Mcp-Method: <method>` 头，且 `params._meta` 必须含 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`，否则 `400 -32602`。

**影响**：主流 MCP 客户端（Claude / Cursor 等，使用 2025-06-18）会被判为不支持版本而拒连。若需兼容线上客户端，需要换用支持稳定版协议的 SDK 版本，或改为自研 JSON-RPC 端点。
（`platform-server/tests/mcp_transport.rs` 以 `server/discover` 作为握手用例覆盖此行为。）

**决策（2026-10-14，已确认）**：**不兼容旧版客户端**。保持 `2026-07-28` + `server/discover`，不做协议降级/多版本协商。后续若要接入线上 MCP 客户端，再单独评估 SDK 版本替换。

## 7. 环境变量覆盖（BE-17 `main.rs`，2026-10-14 冻结）

`config/default.yaml` 保持"本地 `cargo run -f config/default.yaml` 直接可启"不变（`database.url` 为 localhost）。
BE-17 在 `AppConfig::from_file` **之后**按以下**白名单**做环境覆盖（不动冻结的 platform-core）：

| 环境变量 | 覆盖字段 | 说明 |
|---|---|---|
| `DATABASE_URL` | `database.url` | 容器内指向 `db:5432` |
| `PLATFORM_STATS_ADDR` | `stats.addr` | 容器内设为 `0.0.0.0:15020`，否则只监听容器回环，host 端口映射抓不到 |
| `PLATFORM_SERVER_ADDR` | `server.addr` | 可选 |
| `PLATFORM_MCP_HTTP_ADDR` | `mcp.http_addr` | 可选 |

`PLATFORM_JWT_SECRET` 已由 `${VAR}` 占位符在 platform-core 内展开，无需在此重复。
未设置的环境变量不改变配置；覆盖后仍要跑一次 `validate()`。

## 8. platform-datasource / platform-mcp-server 契约（v1，2026-10-14 冻结）

> 由「根据开发文件进行开发」实现，gateway / admin / server 按此调用。**不要**在别的 crate 里重复实现。

### 8.1 platform-datasource

```rust
// 凭证引用（serde tag = "type"，小写）
pub enum CredentialRef { Env{var}, Vault{path,key}, K8s{namespace,name,key}, Inline{value} }
pub fn parse_credential_ref(v: &serde_json::Value) -> Result<CredentialRef, PlatformError>;

#[async_trait] pub trait CredentialResolver: Send + Sync {
    async fn resolve(&self, r: &CredentialRef) -> Result<secret::SecretString, PlatformError>;
}
pub struct EnvResolver;                                     // Env 可用；Inline 一律拒绝
pub struct VaultResolver;   pub fn new(addr, token) -> Self; // Vault KV（v1/v2 自动识别）
pub struct K8sSecretResolver; pub async fn try_default() -> Result<Self, PlatformError>;
pub struct CompositeResolver; pub fn new(env: EnvResolver, vault: Option<VaultResolver>, k8s: Option<K8sSecretResolver>, allow_inline: bool) -> Self;

pub struct PoolConfig { pub max_connections: u32, pub acquire_timeout_secs: u64 }
pub struct DataSourceSpec {
    pub id: String, pub name: String, pub db_type: DatabaseType,
    pub host: Option<String>, pub port: Option<u16>, pub database: Option<String>,
    pub username: Option<String>, pub credential_ref: CredentialRef,
    pub pool: PoolConfig, pub readonly: bool, pub allowed_schemas: Vec<String>,
    pub statement_timeout_secs: u64,
}

#[async_trait] pub trait DatabaseAdapter: Send + Sync {
    fn db_type(&self) -> DatabaseType;
    async fn ping(&self) -> Result<(), PlatformError>;
    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError>;
    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError>;
    async fn describe_table(&self, schema: Option<&str>, table: &str) -> Result<TableSchema, PlatformError>;
    async fn execute_readonly(&self, sql: &str, limit: usize) -> Result<QueryResult, PlatformError>;
    async fn sample_data(&self, schema: Option<&str>, table: &str, limit: usize) -> Result<QueryResult, PlatformError>;
    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError>;
}

pub struct DataSourceHandle;  // Clone
impl DataSourceHandle {
    pub fn id(&self) -> &str;
    pub fn db_type(&self) -> DatabaseType;
    pub fn readonly(&self) -> bool;
    pub fn allowed_schemas(&self) -> &[String];
    pub fn adapter(&self) -> Arc<dyn DatabaseAdapter>;
}

pub struct DataSourceRegistry; // Clone，DashMap 内部
impl DataSourceRegistry {
    pub fn new() -> Self;
    pub fn register(&self, handle: DataSourceHandle);
    pub fn get(&self, id: &str) -> Option<DataSourceHandle>;
    pub fn remove(&self, id: &str) -> Option<DataSourceHandle>;
    pub fn contains(&self, id: &str) -> bool;
    pub fn ids(&self) -> Vec<String>;
    pub fn len(&self) -> usize;
    pub async fn health_check(&self, id: &str) -> Result<HealthReport, PlatformError>;
    pub async fn health_check_all(&self) -> Vec<(String, HealthReport)>;
    pub async fn register_from_spec(&self, spec: &DataSourceSpec, resolver: &dyn CredentialResolver) -> Result<DataSourceHandle, PlatformError>;
}
```

### 8.2 platform-mcp-server

```rust
pub struct Limits { pub max_rows: usize, pub max_bytes: usize, pub timeout_secs: u64 }

/// 只读 SQL 守卫：单语句 + AST 白名单（仅 Query/Explain/Show），递归检查 CTE/子查询。
pub fn guard_sql(db: DatabaseType, sql: &str) -> Result<(), PlatformError>;

pub struct ToolSpec { pub name: String, pub description: String, pub input_schema: serde_json::Value }

pub struct DatabaseTools;
impl DatabaseTools {
    pub fn new(registry: Arc<DataSourceRegistry>, limits: Limits) -> Self;
    /// 只列出 ctx 有权访问的数据源的工具；工具名 = `<datasource_id>_<base>`（六种 base 见 §BE-04）。
    pub fn list(&self, ctx: &TenantContext) -> Vec<ToolSpec>;
    pub async fn call(&self, ctx: &TenantContext, tool_name: &str, args: &serde_json::Value) -> Result<serde_json::Value, PlatformError>;
}
```

六个 base 工具名：`list_schemas`、`list_tables`、`describe_table`、`execute_query`、`sample_data`、`search_schema`。

---

# 冻结接口约定 v2 增补（优化批次）

> 2026-10-14 冻结。**v1 全部条款继续有效**，以下为新增/变更项；实现与本增补不符的以本增补为准。
> 依据：`docs/optimization-plan.md`（决策 D1/D2/D3/D4/D5 见其 §6）。

## 9. 凭证加密（P0）

### 9.1 主密钥
- `PLATFORM_MASTER_KEY`：**base64 编码的 32 字节**密钥，**必填**。
- 缺失、base64 非法、或解码后长度 ≠ 32B ⇒ **启动失败（fail-fast）**，错误信息需含变量名与期望格式。
- **不自动生成、不降级为明文、不写入仓库。**

### 9.2 `CredentialRef` 新增变体
```json
{ "type": "encrypted", "ciphertext": "<base64>", "nonce": "<base64, 12B>", "key_version": 1 }
```
- 算法 **AES-256-GCM**；AAD = 数据源 `id` 的 UTF-8 字节（防密文跨数据源挪用）。
- 每条记录独立随机 nonce；相同密码在不同数据源下必须产生不同密文。

### 9.3 HTTP 请求 / 响应
- `POST /api/v1/datasources`、`PUT /api/v1/datasources/{id}` 请求体新增 **`password: string`（明文，仅入站）**。
- 编辑语义：`password` 缺失或空串 ⇒ **不修改**已有密码。
- 响应**永不**包含 `password`；数据源对象新增 **`has_password: bool`**。
- 传 `password` 时服务端立即加密，写入 `credential_ref`（`type=encrypted`）与 `credential_enc`。

### 9.4 存储
- 迁移 `005_encrypted_credentials.sql`：`datasources` 增列 `credential_enc TEXT`、`key_version INT`。
- `credential_ref`（JSONB）保持 v1 语义；**存量 `env/vault/k8s` 数据源不受影响**。

## 10. 工具治理（P1）

- 表 `tool_policies(tenant_id, datasource_id, tool_name, enabled BOOL, max_rows INT, timeout_secs INT, max_bytes BIGINT, confirm_required BOOL, qps INT, PRIMARY KEY(tenant_id, datasource_id, tool_name))`
- `GET /api/v1/mcp/tools/{name}/policy`、`PUT /api/v1/mcp/tools/{name}/policy`
- 生效顺序：**策略 > 全局默认**（`config.mcp.*`）；未配置策略的工具行为不变。
- `confirm_required = true` 时，调用参数需含 `{"confirm": true}`，否则返回业务错误。

### 10.1 补充约定（2026-10-14 实现时冻结，补齐 §10 未明确项）

- `{name}` 为**限定工具名**即 `<datasource_id>_<tool>`（如 `prod-pg_list_tables`）。服务端据此拆出 `datasource_id` 与裸工具名：表中 `tool_name` 存**裸工具名**（`list_tables` 等 6 个之一），`datasource_id` 单列存储。
- `PUT` 为整体覆盖（upsert）。**不提供 DELETE 端点**：把 `enabled` 置 `true`、其余字段置 `null`、`confirm_required` 置 `false` 即等同「恢复默认」。
- **`enabled = false` 的语义**：该工具**从 `tools/list` 中消失**；直接调用返回 **404 `ToolNotFound`**。（与「未配置」相区分：未配置的策略仍可见、可调用。）
- `confirm_required = true` 且调用未带 `{"confirm": true}` ⇒ **HTTP 409**，`PlatformError::ConfirmationRequired`，错误信息含工具名。
- **新增错误变体**：`PlatformError::ConfirmationRequired(String) → 409`（§14 要求先提再改，此处由 CodeBuddy 记录并实现）。
- 策略**不在请求路径上查库**：服务端启动时把全表加载进内存（`platform-core::PolicyStore`），`PUT` 成功后即时刷新。
- `GET` 返回**合成后**的策略（未配置时给出全局默认值：`enabled=true`、其余 `null`/`false`），供前端直接渲染。
- **权限**：`GET` 需 `can_read_datasource()`（三种角色皆可），`PUT` 需 `can_manage_settings()`（仅 `admin`）。
- **工具入参 Schema**：为满足 §10 的 `{"confirm": true}`，六个工具的 `input_schema` 均新增可选的 `confirm: boolean`（`additionalProperties` 仍为 `false`）。
- `DatabaseTools` 新增 `with_policies(PolicyStore)` 构造器（**新增而非改签名**，§8.2 的 `new`/`list`/`call` 保持不变）。
- `PUT` 的业务校验：`max_rows`/`max_bytes`/`timeout_secs`/`qps` 若显式传 `0` 一律 **400**（省略即表示「不覆盖」）。

## 11. 权限矩阵（P1）

- 表 `role_grants(tenant_id, role TEXT, kind TEXT CHECK(kind IN ('datasource','tool','operation')), target TEXT, allow BOOL)`
- `GET /api/v1/roles/{role}/grants`、`PUT /api/v1/roles/{role}/grants`
- **判定单一来源**：由 `platform-core` 提供 `authorize(ctx, kind, target) -> bool`，**gateway 与 admin 必须都调用它**，禁止各自实现（上一轮的重复实现问题不得重演）。

### 11.1 补充约定（2026-10-14 实现时冻结，补齐 §11 未明确项）

- **唯一键**：`(tenant_id, role, kind, target)`。存在记录即以其 `allow` 为准，因此 `allow = false` 可用于**收窄**某角色在某一点的权限。
- **`PUT` 语义**：整体替换该 `role` 在调用者租户下的**全部**授权（单事务先删后插）。请求体：
  ```json
  { "grants": [ { "kind": "datasource", "target": "prod-pg", "allow": true },
                { "kind": "operation",  "target": "audit:read", "allow": false } ] }
  ```
  空数组即清空，行为回到默认矩阵。
- **`operation` 的 target 词表**（与 `Permission` 的 `Display` 一致，共 5 个）：
  `datasource:read`、`datasource:write`、`tool:call`、`audit:read`、`settings:manage`。
- **`tool` 的 target**：**裸工具名**（`execute_query` 等 6 个之一），跨数据源生效。`datasource` 与 `tool` 是两层正交的判定。
- **判定入口**：`platform-core` 的 `GrantStore::authorize(ctx, kind, target) -> bool`；并额外提供 `authorize_operation(ctx, Permission)` 以便 handler 用枚举表达。
- **回退语义（保证向后兼容）**——`(tenant, role, kind, target)` 无显式记录时按既有矩阵回退：
  | kind | 无记录时的结果 |
  |---|---|
  | `datasource` | `ctx.allows_datasource(target)`（admin / 空白名单 / 显式清单） |
  | `tool` | `role.can_call_tools()` |
  | `operation` | `Permission::is_granted(role)`（即 §BE-08 矩阵） |
  
  ⇒ **未配置任何授权的租户，行为与实现前完全一致**（有专门的穷举测试锁住这一点）。
- **admin 自身不可被改写**：`PUT /api/v1/roles/admin/grants` 返回 **400**。否则一旦把 `settings:manage` 从 admin 摘掉，将没有任何界面能改回来（自锁死）。如需放开需另配恢复通道。
- **端点权限**：`GET`/`PUT` 均需 `settings:manage`（admin）。
- 授权表**启动时加载进内存**（`GrantStore`，ArcSwap），`PUT` 成功后即时刷新，请求路径不查库。
- `Permission` 由 `platform-auth` 迁至 `platform-core`（`platform-auth` 继续 re-export，路径不变）；原先无人调用的 `platform_auth::authorize(role, permission)` 保留为薄封装。

## 12. resources / prompts（P1，D3 决策：都做）

管理 API：
- `GET /api/v1/mcp/resources`、`POST /api/v1/mcp/resources/read`（body `{"uri": "..."}`）
- `GET /api/v1/mcp/prompts`、`POST /api/v1/mcp/prompts/{name}/render`（body `{"arguments": {...}}`）

MCP 侧需支持（协议 `2026-07-28`）：`resources/list`、`resources/read`、`prompts/list`、`prompts/get`。

资源最小集（每个数据源的数据字典）：
- `db://<datasource_id>/schemas`
- `db://<datasource_id>/tables`
- `db://<datasource_id>/table/<schema>/<table>/ddl`

Prompt 模板最小集：`analyze_table`、`explain_query`。

resources / prompts **同样受第 11 节授权矩阵约束**。

### 12.1 补充约定（2026-10-14 实现时冻结，补齐 §12 未明确项）

**SDK 可行性已实测**：`rust-mcp-sdk` 2.0 的 `ServerHandler` 提供
`handle_list_resources_request` / `handle_list_resource_templates_request` /
`handle_read_resource_request` / `handle_list_prompts_request` /
`handle_get_prompt_request`，默认实现返回 method-not-found。

**归属**：资源/提示词的**内容构造**放在 `platform-mcp-server`（它已拥有数据库自省能力，§8.2 禁止在别处重复实现）；MCP 协议侧在 `platform-gateway`；REST 镜像在 `platform-admin`。

```rust
// platform-mcp-server —— 新增（本批冻结）
pub struct ResourceSpec {
    pub uri: String,           // db://<datasource_id>/...
    pub name: String,          // 展示名，含数据源名
    pub description: String,
    pub mime_type: String,     // application/json | application/sql
}
pub struct PromptArgument { pub name: String, pub description: String, pub required: bool }
pub struct PromptSpec { pub name: String, pub description: String, pub arguments: Vec<PromptArgument> }
pub struct ResourceBody { pub uri: String, pub mime_type: String, pub text: String }
pub struct PromptMessageBody { pub role: String, pub text: String }   // role: user | assistant
pub struct PromptBody { pub description: String, pub messages: Vec<PromptMessageBody> }

pub struct McpCatalog;   // Clone
impl McpCatalog {
    pub fn new(registry: Arc<DataSourceRegistry>, grants: GrantStore) -> Self;
    /// 可见资源的物化列表（每个可见数据源 2 条：schemas、tables）。
    pub fn list_resources(&self, ctx: &TenantContext) -> Vec<ResourceSpec>;
    /// 资源模板（每个可见数据源 1 条：`db://<id>/table/<schema>/<table>/ddl`）。
    pub fn list_templates(&self, ctx: &TenantContext) -> Vec<ResourceSpec>;
    pub async fn read(&self, ctx: &TenantContext, uri: &str) -> Result<ResourceBody, PlatformError>;
    /// 提示词是全局的，不随数据源变化。
    pub fn list_prompts(&self) -> Vec<PromptSpec>;
    pub async fn render_prompt(&self, ctx: &TenantContext, name: &str, args: &Value) -> Result<PromptBody, PlatformError>;
}
```

**URI 形状**（`snake_case` 的数据源 ID 直接内嵌）：

| URI | mimeType | 内容 |
|---|---|---|
| `db://<ds>/schemas` | `application/json` | `{"schemas":["public",...]}` |
| `db://<ds>/tables` | `application/json` | 该源全部表（`list_tables(None)`） |
| `db://<ds>/table/<schema>/<table>/ddl` | `application/sql` | 由 `describe_table` 渲染的 `CREATE TABLE` 草图 |

**授权（§11 复用，不新增词表）**：
- 资源：先判 `datasource` 层（target = 数据源 ID），再判 `operation` 层 `datasource:read`。任一不过 → **不列出**；直接 `read` → **403**。
- 提示词 `list`：判 `operation` 层 `tool:call`（模板是全局的，不含任何数据源数据）。
- 提示词 `get`/`render`：先判 `tool:call`，**再按参数中的 `datasource_id` 判一层 `datasource`**。
  理由：渲染结果会嵌入该数据源的真实表/列（见下 §12.1 的 Prompt 最小集），若只判 `tool:call`，
  一个带数据源 allow-list 的 `viewer` 就能读出他无权访问的数据源结构——属数据泄露。
  被拒 → **403**。（2026-10-14 由 be-gateway / be-admin 提出，docs owner 采纳并冻结。）

**Prompt 最小集**：`analyze_table`（参数 `datasource_id`、`schema` 可选、`table` 必填）、`explain_query`（参数 `datasource_id` 必填、`sql` 必填）。渲染结果为一个 `user` 角色的消息文本；模板内容由实现决定，但**必须包含表/查询的实际上下文**（列清单或 SQL 原文），不得只是泛泛的指令。

**错误映射**：URI 不合法或数据源不存在 → **404**；资源/提示词被授权拒绝 → **403**；缺少必填参数 → **400**；提示词名未知 → **404**。

**REST 镜像**（§12 已列，响应形状在此冻结）：
- `GET /api/v1/mcp/resources` → `{ items: ResourceSpec[] }`（仅物化资源；模板另见 `templates` 字段）
- `POST /api/v1/mcp/resources/read` body `{"uri":"..."}` → `ResourceBody`
- `GET /api/v1/mcp/prompts` → `{ items: PromptSpec[] }`
- `POST /api/v1/mcp/prompts/{name}/render` body `{"arguments":{...}}` → `PromptBody`
- 权限：`GET` 需 `datasource:read`；`read`/`render` 需 `tool:call`（与 MCP 侧同一判定）。

### 12.2 实现时补充 / 实测警告（2026-10-14）

- **§12.1 的类型必须派生 `Serialize` + `Deserialize`**：`platform-admin` 的 DTO 直接内嵌
  `ResourceSpec` / `PromptSpec` / `ResourceBody` / `PromptBody`，缺 `Serialize` 会导致 admin 侧编译失败。
- **新增错误变体** `PlatformError::BadRequest(String) → 400`：用于「请求合法但参数语义无效」
  （如提示词缺必填参数）。原先只能借 `SqlRejected`，语义不符。
- **MCP 协议侧的 resources/prompts：已实测可用**（2026-10-14 复核，5 个方法全部返回正确结果）：

  | 方法 | 请求头要求 | 结果 |
  |---|---|---|
  | `resources/list` | `Mcp-Method` | `resources[]`（每个可见数据源 2 条） |
  | `resources/templates/list` | `Mcp-Method` | `resourceTemplates[]`（DDL 模板） |
  | `resources/read` | `Mcp-Method` + **`Mcp-Name`** | `contents[].text`，如 `{"schemas":["main"]}` |
  | `prompts/list` | `Mcp-Method` | `prompts[]`（含 arguments 与 required） |
  | `prompts/get` | `Mcp-Method` + **`Mcp-Name`** | `messages[]`，正文含真实表上下文 |

- **`Mcp-Name` 头（SEP-2243）**：`resources/read` 与 `prompts/get` 必须携带（分别为 URI 与提示词名），
  否则返回 `400 -32020 Missing required Mcp-Name header`。这是**客户端职责**，不是服务端缺陷。
- **一度被误判为「不可用」的经过（记录以免重犯）**：实测曾得到 `-32601 Method not found`，
  据此一度怀疑 SDK 的方法分类层。真实根因是**当时 handler 未挂 catalog**（装配是后续补的），
  而 handler 在 `catalog == None` 时返回了**通用文案**的 `method_not_found()`，与 SDK 默认文案相仿，
  于是被误读为「请求没进覆写」。**修正**：catalog 缺失属于装配错误，现返回
  **`-32603` + `MCP resource/prompt catalog is not configured`**，不再伪装成未知方法。
  **教训**：错误码要能区分「方法不存在」与「服务未就绪」；并行开发下必须用**当前源码重建**后再下结论。


## 13. 前端约定

- 数据源表单「凭证」分区**默认「用户名 + 密码」**；`env / vault / k8s` 收进「高级」折叠（D2）。
- 新增设计 token 层，统一走 `a-config-provider` 的 `token` + `uno.config.ts` 的 theme。
- **不得引入新的 npm 依赖**：该环境对 24h 内发布的包有供应链策略，新增依赖需重写 lockfile。UI 优化只能用现有 `ant-design-vue` / `unocss` / `echarts` / `@ant-design/icons-vue`。

## 14. 文件归属（本批次，越界即冲突）

| 范围 | owner |
|---|---|
| `backend/crates/platform-datasource/**` | be-dsrc（**本批缺位**，2026-10-14 起 §15.2 的自省字段改造临时划给 **be-gateway**） |
| `backend/crates/platform-storage/**` | be-storage（**本批缺位**，2026-10-14 起 §16.1 的清理方法临时划给 **be-admin**） |
| `backend/crates/platform-mcp-server/**` | be-gateway |
| `backend/crates/platform-admin/**`、`backend/crates/platform-server/**` | be-admin |
| `backend/crates/platform-gateway/**`、`platform-auth/**`、`platform-core/**` | be-gateway |
| `frontend/**` | fe-dev |
| `deploy/**`、`.env.example`、`docker-compose*.yml` | ops-dev |
| `docs/interfaces.md`、`docs/optimization-plan.md`、`docs/dev-spec-v1.1.md`、`docs/progress.md` | CodeBuddy |

> §14 原表遗漏 `platform-mcp-server`，2026-10-14 补入 **be-gateway**（与 gateway 同属 MCP 域，且 §8.2 已冻结其对外契约）。

### 14.1 团队协作流程（2026-10-14 起生效）

以下规则来自一次真实的多代理并行开发（§12 resources/prompts 批次），每条都由实际代价换来：

1. **产出必须落在 `/workspace`**。成员会话可能被隔离在 `.codebuddy/worktrees/bg-*`（系统级
   worktree 隔离），只写那里**不算交付**。写完须同步到 `/workspace` 再验证——
   在隔离 worktree 里跑测试等于自测空气。
2. **汇报必须附真实命令输出**，「声称完成」一律不采信。本批出现过「零改动却报完成」与
   「编译不过却报全绿」。统一验收口径：`git status --short` 能看到自己新增的文件 +
   后端 `cargo fmt --check` / `clippy --all-targets -D warnings` / 相关 crate `cargo test` +
   前端 `corepack pnpm verify`。
3. **不越界改文件**：严格按本节的 owner 划分；`docs/**` 只有 docs owner（CodeBuddy）能改。
4. **契约先冻结再并行**：动手前先读本文件对应章节并按其形状实现，不要自创；
   发现契约缺口或有异议，回报 docs owner 由其更新后再动代码（§10.1/§11.1/§12.1 即此机制产物）。
5. **共享 `target/` 下的并发构建不能作为结论依据**。判定「某功能不可用」前必须用
   **当前源码重新构建**再验证；错误码要能区分「方法不存在」与「服务未就绪」——
   否则会把装配错误误读成 SDK/协议缺陷（§12.2 记录了一次此类误判）。
   同理：**集成方只在全员声明「空闲」后取样评估**——在成员编辑中途取样，会把中间态
   误判为最终态（本批发生过一次：把「编辑进行中」误读为「未过 rustfmt」）。
6. **提交权收归集成方**：成员不 `git commit` / `git push`；由集成方在全员空闲（冻结）
   后统一跑门禁并提交，既避免半成品入库，也避免并发构建使门禁结果不可信。
7. **一个文件一个 owner**：需要两人改同一文件时，串行派发并等待完成事件，不要并行。
8. **收到「任务」先验证它真实存在**：确认 `ChannelTasks list` 里有该任务、且本文件里有对应的
   契约章节，两者缺一就**不要动代码**，回报文档 owner 澄清。理由：曾出现「任务创建事件已送达、
   但看板无该任务且契约章节不存在」的幽灵任务（§16.4「token 采样」），若照做会产出无人认领、
   无契约支撑的代码。**拒绝执行不存在的工作是正确行为，不是拖延。**

> **契约本身**（`platform-core` 对外类型 / 错误 / `authorize` 签名）如需变更，**先在群里提出**，由 CodeBuddy 更新本文件后再动代码。

---

## 15. 调用面板 / Catalog / 调试联调（P2，2026-10-14 冻结）

### 15.1 SQL 只读预检端点（2.3 需要）

```
POST /api/v1/mcp/sql/precheck
body:  { "datasource_id": "smoke-sqlite", "sql": "SELECT 1" }
200 :  { "allowed": true }
200 :  { "allowed": false, "reason": "SQL rejected by read-only guard: …" }
404 :  数据源不存在（或不属于调用者租户——不泄露存在性）
```
- **判定必须调用 `platform_mcp_server::guard_sql(db_type, sql)`**，禁止前端或 admin 另写一份
  （§11 的「单一来源」同样适用于守卫）。
- `datasource_id` 只用于取 `db_type`（从平台元数据读，无需打开连接）。数据源不存在 → **404**。
- 权限：`tool:call`（与 `execute_query` 一致）。
- **空 `sql` 与语法错误一律返回 `200 {allowed:false, reason}`**（不是 400）：
  该端点的语义是「给出裁决」，且调用面板防抖会频繁发送空串，返 400 会把界面刷满错误提示。
  （2026-10-14 由实现验证后修订：原稿写 400，实测实现为裁决式，判断为更优，故改契约而非改代码。）
  ⇒ 前端**不要**在 `sql` 为空时调用（§15.3）。
- 目的：调用面板边输入边预检、被拒即时标红；**不代表执行**。

### 15.2 自省字段扩展（2.4 需要）

`platform-core::types` 增补（**向后兼容：全部为新增可选字段，旧数据序列化不变**）：

```rust
pub struct ColumnInfo {
    // 既有: name, data_type, nullable, default, primary_key
    pub comment: Option<String>,      // 列注释；SQLite 等无注释能力时为 None
}
pub struct TableSchema {
    // 既有: schema, name, columns, indexes
    pub foreign_keys: Vec<ForeignKeyInfo>,   // 无外键能力时为空数组
    pub estimated_rows: Option<i64>,         // 行数「估算」（PG reltuples / MySQL TABLE_ROWS）；无法估算时 None
}
pub struct ForeignKeyInfo { pub name: Option<String>, pub columns: Vec<String>,
                            pub referenced_table: String, pub referenced_columns: Vec<String> }
```
- 三个适配器（PG / MySQL / SQLite）各自实现；**SQLite 无列注释**，`comment` 恒 `None`，
  外键用 `PRAGMA foreign_key_list`；`estimated_rows` 一律是**估算**，界面必须标注「估算」。
- `describe_table` 的 MCP 工具输出随之带上这些字段；前端按可选字段渲染。

### 15.3 前端约定（本批）

- **不引入新依赖**（§13 仍然有效）⇒ SQL 输入用等宽 `<textarea>` + 服务端预检标红，
  **不做语法高亮**（无 Monaco/CodeMirror 可用）。若将来要真正的代码编辑器，需先走依赖评审。
- **调用模板存 `localStorage`**（决策）：2.6 的「保存调用模板」按**浏览器本地**保存，
  `key` 形如 `dai.toolTemplates.v1`。理由：避免为一个联调便利功能新增表 + 端点 + 迁移；
  若将来需要团队共享，再按新表方案升级（届时补 15.4）。
- **预检调用**：仅当 `sql` **非空**时才打 `POST /mcp/sql/precheck`（§15.1 已说明空串会返回裁决式
  的 `allowed:false`，前端跳过可避免空输入就标红）；输入防抖 ≥300ms，网络错误不阻塞输入。
- 「生成客户端配置片段」必须提示协议版本约束（`2026-07-28`，见 §6.1）与
  `resources/read` / `prompts/get` 需要 `Mcp-Name` 头（§12.2）。
- 2.3 的「错误分类展示」按 HTTP 码分类：400 参数/SQL 拒绝、403 授权、404 不存在、
  429 限流、5xx 服务端；每类给处置建议。

---

## 16. 欠账清理 / Agent 可靠性 / 前端基线（2026-10-14 冻结）

### 16.1 删除数据源时级联清理（对应 §7.8 欠账）

- 删除数据源（`DELETE /api/v1/datasources/{id}`）**必须同时清理**该源的：
  - `tool_policies` 中 `(tenant_id, datasource_id = 该源)` 的全部行；
  - `role_grants` 中 `kind = 'datasource'` 且 `target = 该源` 的全部行。
- **同一事务内**完成；清理失败则整个删除回滚并返回错误（不把「清理不干净」当成功）。
- `role_grants` 里 `kind = 'tool'`（跨源）与 `'operation'` **不清理**。
- 说明：两张表仍**不设外键**（§10/§11 的理由不变），改用显式清理达成同等效果。
- 归属：本批 `platform-storage/**` 临时划给 **be-admin**（be-storage 缺位，§14 同步注记）。

### 16.2 工具 `output_schema`（Agent 侧可靠性）

- 六个基础工具在 `tools/list` 中**声明 `output_schema`**，与 `structured_content` 的真实形状一致：
  - `list_schemas` → 字符串数组
  - `list_tables` / `search_schema` → 对象数组（字段随各自 DTO）
  - `describe_table` → 对象（含 §15.2 的 `columns`/`indexes`/`foreign_keys`/`estimated_rows`）
  - `execute_query` / `sample_data` → 对象（`columns`/`rows`/`row_count`/`truncated`/`duration_ms`）
- **不引入 JSON Schema 校验依赖**；测试用**结构化断言**（顶层类型一致 + 对象结果的
  `properties` 覆盖实际出现的键），不做完整校验。
- 归属：be-gateway。

### 16.3 前端设计基线与组件层（对应 §3.1 / §3.2）

- **设计 token 单层**：统一经 `a-config-provider` 的 `token` 注入，变量集中在
  **一个** `src/theme/tokens.ts`；`uno.config.ts` 只做映射，**页面里不得散写色值与尺寸**。
- **共享组件层**：至少抽出并复用——列表页外壳（筛选栏 + 表格 + 分页 + 空态/错误态）、
  表单抽屉、状态标签（沿用 `utils/auditStatus.ts` 的单一来源模式）、加载/错误占位；
  **新页面不得再各写一套**。
- 不引入新依赖（§13），不替换 UI 框架。
- 归属：fe-dev。
