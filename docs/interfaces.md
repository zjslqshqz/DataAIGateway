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
  即 `code = PlatformError::api_code()`，非 0 代表业务错误。
  **2026-11-09 修订（§45）**：失败时 `data` 不再固定为 `null`，改为 `{ "error": { "code", "message", "retryable", "details" } }`；429 同时在 `data` 保留 `retry_after_secs` / `quota_remaining` / `reset_at`。顶层 `code` / `message` / HTTP 状态码不变。前端 `request.ts` 只在 `code === 0` 时返回 `data`，否则 `message.error(message)`；HTTP 401 清 token 跳登录，403 提示无权限。

## 2. 分页约定（BE-10 / 所有列表端点）

- 请求 query：`page`（1 基，默认 1）、`page_size`（默认 20，上限 100），再加上各端点自己的筛选参数。
  - `GET /api/v1/datasources?type=&status=&keyword=&tags=`（`tags` 为逗号分隔、**AND** 语义，§36.2）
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

### 2.1 列表排序（M9 FE1，2026-10-27 冻结）

四个列表端点新增**可选** `sort_by` / `order`，用于服务端排序；不传时行为与旧版完全一致（响应形状与默认顺序都不变）。

- 端点：`GET /api/v1/users`、`GET /api/v1/tenants`、`GET /api/v1/datasources`、`GET /api/v1/audit/logs`（CSV 导出沿用同一组参数）。
- `order`：`asc` | `desc`，缺省 `desc`；其他值 ⇒ **400**。
- `sort_by`：必须命中该端点白名单；未知列 ⇒ **400**。服务端只把枚举映射为固定列名，**不使用请求字符串拼接 SQL**。
- 只传 `order` 不传 `sort_by` ⇒ 视为未请求排序，按默认顺序返回（向后兼容）。
- **稳定分页**：排序字段后追加 `id` 作为 tie-breaker，方向与 `order` 相同（如 `name ASC, id ASC`）。
- **NULL 语义（2026-10-27 冻结）**：可空列的 `NULL` **恒排最后**（显式 `NULLS LAST`），与 `order` 无关，也**不依赖** PostgreSQL 的方向相关默认值（默认是 `ASC` ⇒ NULLS LAST、`DESC` ⇒ NULLS FIRST）。目前只有 `audit_logs.duration_ms` / `audit_logs.result_rows` 可为 NULL；`id` tie-breaker 是主键，不会为 NULL。理由：`duration_ms DESC` 的业务含义是「最慢优先」，耗时为「未知」的记录不应占据顶部；一条规则对两个方向也更好预期。实现见 `platform-storage` 的 `sort::order_clause`。
- 响应仍是 §2 的 `{ items, total, page, page_size }`，不新增字段。

| 端点 | `sort_by` 白名单 | 缺省顺序 |
|---|---|---|
| `/api/v1/users` | `username`、`role`、`created_at` | `created_at ASC, id ASC` |
| `/api/v1/tenants` | `name`、`created_at` | `created_at DESC, id DESC` |
| `/api/v1/datasources` | `name`、`db_type`、`status`、`created_at` | `created_at DESC, id DESC` |
| `/api/v1/audit/logs` | `created_at`、`tool_name`、`status`、`duration_ms`、`result_rows` | `created_at DESC, id DESC` |

> 表里的默认顺序是简化写法；实际 SQL 在**排序列**上总带 `NULLS LAST`（见上条），如 `created_at DESC NULLS LAST, id DESC`。

前端：`useTableQuery` 把 antd `sorter` 解析为 `sort_by` / `order`，排序变化时重置到第 1 页；`users` / `tenants` / `datasources` / `audit` 四页改为服务端排序，其余页面保持客户端排序。

## 3. 导出

- `GET /api/v1/audit/logs/export`：返回 `Content-Type: text/csv`，`Content-Disposition: attachment`，**不是** envelope；前端用 `responseType:'blob'` 下载。

## 4. 登录

- `POST /api/v1/auth/login` 请求 `{ "username": "...", "password": "...", "tenant": "<id>" }`
  - `tenant` **可选**（BE1，2026-10-17 冻结）：省略或空串 = `default` 租户（**向后兼容**，旧客户端无感）。
  - 按 `(tenant_id, username)` 查用户（`users` 表 `UNIQUE(tenant_id, username)`，迁移 001）；JWT `Claims` 已含 `tenant_id`，**无需改表**。
- 成功 `data`：
  ```json
  { "token": "<JWT>", "role": "admin|operator|viewer", "tenant_id": "<id>", "expires_at": 1710000000 }
  ```
  `expires_at` 为 Unix 秒。

### 4.1 多租户登录（BE1，2026-10-17 冻结）

- **统一失败语义（防租户探测）**：`tenant` 不存在、用户不存在、口令错误**一律返回相同的 401**（同错误码同文案），响应不得泄露「租户是否存在」。
- **词法处理**：`tenant` 非空但不符合 §5.4 id 词法（`[A-Za-z0-9_-]{1,64}`）时，按「不存在」走统一 401，**不单独 400**（避免成为租户存在性探针）。
- **登录面限速（防爆破）**：在 `platform-admin` 登录 handler 内以 `DashMap` 令牌桶实现，键为 `(客户端 IP, username)`，建议 ≤10 次/分钟，超限 **429**；登录成功重置该键计数。判定放 admin 而非 gateway：gateway 的 `ToolGovernor` 只覆盖 MCP 路径，登录端点归 admin（实现时在代码注释写明此理由）。
- **前端**：登录页增加可选「租户」输入框（placeholder 提示缺省 `default`，走 i18n，zh-CN/en-US 同步）；现有「账号 + 密码」流程与响应处理不变。
- **`default` 租户解析**：继续用 `AdminState.default_tenant`（既有字段，**非硬编码字符串**）；`tenant` 缺省时取该值。
- **受信代理下的客户端 IP（A4，2026-10-28 冻结）**：限速键里的「客户端 IP」默认取 TCP 对端地址（`ConnectInfo`）。`PLATFORM_TRUST_PROXY=1` 时改取 `X-Forwarded-For` **最左**一个可解析的 IP（头缺失 / 全非法则回退对端地址），见 §7 与 §19.3(b)。限速键形状 `(IP, username)` 与 429 语义不变。
- **两步登录（TOTP，2026-11-30 冻结，additive）**：
  - 未启用 TOTP：`POST /api/v1/auth/login` 成功形状不变，仅新增 `totp_required: false`。
  - 已启用 TOTP：密码校验通过后返回 200 `{ "totp_required": true, "challenge": "<短寿命挑战>", "challenge_expires_at": <unix 秒> }`，**不含 token / role / tenant_id**；第二步 `POST /api/v1/auth/login/totp` 请求 `{ "challenge": "...", "code": "123456" }`，成功返回原会话形状（`totp_required: false`）。
  - `challenge` 有效期 300s，绑定 `sub` / `tenant_id` / `token_version`，使用**独立签名域**，不能作为 Bearer 访问令牌；客户端只保存在内存，不落 localStorage。
  - **失败语义**：验证码错误/已使用、challenge 过期/伪造、setup/disable 的密码错误**一律 400**（不得 401，避免前端清会话跳登录）；429 沿用登录限速。
  - **限速**：两步共用 `(客户端 IP, username)` 计数器，仅第二步成功清零；每个 challenge 额外最多 5 次失败。
  - **兼容性**：未启用用户字节级兼容（仅多一个布尔字段）；启用用户为 opt-in，需前后端同批部署。

## 5. 端点归属

- `GET /api/v1/health` 归 **BE-17（platform-server 组装时挂载）**，BE-10 不重复注册。契约：`{"code":0,"data":{"status":"ok"}}`。

## 5.1 settings 未知 key

- `SettingsRepo::set` 对非白名单 key 返回 `Err(PlatformError::Config)`。
- **admin 必须先用 `is_managed_key` / `MANAGED_KEYS` 校验**，非法 key 直接返回 **HTTP 400**；不要依赖把 `Config` 映射成 400（`PlatformError::Config` 默认 http_status 是 500）。
- 当前 `MANAGED_KEYS` = `rate_limit.global_qps`、`rate_limit.per_datasource_qps`、`audit.enabled`、`ui.theme`（与 FE-12 写入的 key 一致）+ `audit.retention_days.<tenant_id>`（BE3，2026-10-17 冻结；**前缀模式**：`is_managed_key` 须接受此前缀 + 合法 tenant id 词法，见 §17.1）。

## 5.2 `GET /api/v1/auth/userinfo`（BE-10 补充端点，2026-10-14 冻结）

规格书 §BE-10 路由表未列出，但 SPA 基于 token 会话，刷新页面需要重新取用户信息，故增设：

- `GET /api/v1/auth/userinfo` → `data`: `{ "username": "...", "role": "admin|operator|viewer", "tenant_id": "...", "datasource_ids": ["..."] }`
- 认证同其它端点（Bearer JWT）；数据来自 `TenantContext`。

## 5.3 用户管理端点（B1，2026-10-15 冻结）

> ✅ **已实现（B1，2026-10-15）**：`platform-admin` 的 `ADMIN_ROUTES` 已挂 `/api/v1/users`（`GET` 列表 / `POST` 创建）、`/api/v1/users/{id}/role`（`PATCH` 改角色）、`/api/v1/users/{id}`（`DELETE`）；存储层 `UserRepo` 已含 `update_role` / `delete`（事务化，含防自删与防最后一个 admin 降级/删除）。前端 `/users` 页已上线，可联调。（原文「尚未实现」的注记已作废。）

- **TOTP 状态与管理员重置（2026-11-30 冻结，additive）**：用户列表项新增 `totp_enabled: boolean`（不含 secret）；新增 `POST /api/v1/users/{id}/totp/reset`（`user:manage`）：清空该用户 TOTP 绑定并 `token_version += 1`（吊销现有会话），成功 204；未知/跨租户 404。审计动作 `user.totp_reset`，快照只含 `{totp_enabled}`。

**端点**

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/v1/users` | 列**调用者租户**下的用户，分页同 §2（`?page=&page_size=`），返回 `{items,total,page,page_size}` |
| POST | `/api/v1/users` | 创建用户，body `{username, password, role}` |
| PATCH | `/api/v1/users/{id}/role` | 修改角色，body `{role}` |
| DELETE | `/api/v1/users/{id}` | 删除用户 |

**数据形状**
- 列表项 / 创建响应：`{ "id": "...", "username": "...", "role": "admin|operator|viewer", "created_at": "<RFC3339>" }`。
- **永不返回 `password_hash`**（与 §9.3「响应永不包含 password」同一原则）；`tenant_id` 为调用者租户，不入响应。
- `password` 明文仅入站，服务端以 **Argon2id** 哈希后入库（复用 §3.7 CLI 同一哈希路径）。
- `username` 在**租户内唯一**（`users` 表 `UNIQUE(tenant_id, username)`，迁移 001）。

**授权与隔离**
- **admin only**：判定走 §11 的单一来源 `GrantStore::authorize`；**权限点为 `user:manage`**（A2，2026-10-28 起；本批此前沿用 `settings:manage` 的约定已由 §21.1 取代）。回退矩阵仅 admin 拥有。
- 所有读写**限定在 `ctx.tenant_id`**：`{id}` 不属于调用者租户时按 **404** 处理（不泄露跨租户存在性，与 §15.1 同法）。

**业务规则 / 错误码**
- `role` 不在 `admin|operator|viewer` 词表、或 `username`/`password` 为空 ⇒ **400**。
- 创建时用户名在租户内重复 ⇒ **409**。
- 删除**自己**（`{id}` == 调用者 user id）⇒ **409**。
- 目标用户是租户内**最后一个 admin** 时，禁止「降级」（PATCH 将其改为非 admin）与「删除」（DELETE）⇒ **409**。（防止租户自锁死，与 §11.1「admin 不可被改写」同旨。）
- `{id}` 不存在 ⇒ **404**。
- **新增错误变体**：`PlatformError::Conflict(String) → HTTP 409`（用于上述 409 分支）。
- `{id}` 非 UUID 形态不单独定义——按「查无此人」⇒ 404 处理，不额外放宽。

**需实现方补齐（B1）**
- 存储层新增 `UserRepo::update_role`、`UserRepo::delete`，以及判定「最后一个 admin」所需的计数/列举能力（同一事务内校验，避免并发竞态）。
- `platform-admin`：`handlers/users.rs` + `router.rs` 注册 4 条路由并**同步加入 `ADMIN_ROUTES` 常量**（该常量是路由的单一事实来源，配套用例会锁定）。

## 5.4 租户管理端点（B4，2026-10-15 冻结）

> ✅ **已实现（B4，2026-10-15）**：`platform-admin` 的 `ADMIN_ROUTES` 已挂 `/api/v1/tenants`（`GET` 列表 / `POST` 创建）、`/api/v1/tenants/{id}`（`GET` 读取 / `PATCH` 改名 / `DELETE` 删除）；存储层 `TenantRepo` 新增 `list_page` / `count` / `update_name` / `delete_if_empty`。前端 `/tenants` 页按本节建。

**端点**

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/v1/tenants` | 列**全部**租户，分页同 §2（`?page=&page_size=`），返回 `{items,total,page,page_size}` |
| POST | `/api/v1/tenants` | 创建租户，body `{id?, name}`；`id` 省略时服务端生成 UUID |
| GET | `/api/v1/tenants/{id}` | 读取单个租户 |
| PATCH | `/api/v1/tenants/{id}` | 修改名称，body `{name}` |
| DELETE | `/api/v1/tenants/{id}` | 删除租户（默认**仅空租户**，见下；显式级联见 §5.4.1） |

**数据形状**
- 列表项 / 创建 / 读取 / 改名响应：`{ "id": "...", "name": "...", "created_at": "<RFC3339>" }`（直接序列化 `platform_storage::Tenant`）。
- `id` 词法：`1..=64` 个 `[A-Za-z0-9_-]`；服务端自动生成时为 UUID（含 `-`，合法）。
- 列表按 `created_at DESC, id DESC` 排序（**最新在前**，稳定分页）；**新建租户排在第一页**（2026-10-15 调整，原 ASC/末页 已作废）。

**授权与隔离**
- 权限点：**`tenant:manage`**（BE2，2026-10-17 冻结；新增词表项，见 §11.1）。回退矩阵中仅 **admin** 拥有；可通过 `role_grants` 的 `operation` 授权显式授予/收窄（`admin` 角色自身不可改写，见 §11.1）。
- 租户是**平台级**资源（非租户内资源）：判定 = **`tenant:manage` ∧ `ctx.tenant_id == default_tenant`**；其他租户的调用者 ⇒ **403**（不泄露跨租户存在性）。
  - `default_tenant` 是既有的 `AdminState.default_tenant` 字段（`auth/login` 已按它解析用户），**非硬编码字符串**。
  - BE1（多租户登录）落地后该 403 分支**已可达**：非 default 租户的 admin 可登录，但不可枚举全平台租户。后续若放开「各租户自管本租户」，须另开契约（去掉 default 限定 + 授权作用域），**本版不做**。

**业务规则 / 错误码**
- `id` 非法（非 `[A-Za-z0-9_-]`、超 64 字符）、`name` 空 ⇒ **400**。
- 创建时 `id` 已存在 ⇒ **409**（含 Postgres `23505` 并发兜底）。
- `{id}` 不存在 ⇒ **404**。
- 删除 `default` 租户 ⇒ **409**。
- 删除**仍有行**的租户 ⇒ **409**。判定覆盖：`users` / `datasources` / `api_keys` / `external_mcp_targets`（FK 表），`audit_logs` / `settings` / `tool_policies` / `role_grants` / `tool_usage_daily`（仅带 `tenant_id`、无 FK 的表），以及 2026-11-09 起纳入判空的 `mask_policies` / `admin_changes`（见 §5.4.2）。`column_masks` / `tenant_tags` 属派生数据，不参与判空，由级联删除显式清理。
- **DELETE 默认不级联**：不传 `cascade` 时不做级联删除。理由：上述前 4 张表是 `REFERENCES tenants(id)` 且**无** `ON DELETE CASCADE`，强删要么 `23503`、要么在无 FK 的表留孤儿；且静默删除租户的 `audit_logs` 与 B3 归档策略冲突。显式级联通道见 §5.4.1（2026-10-27 另开契约，需 `cascade=true` + `confirm`）。
- 「查空 + 删」在**单事务**内完成，防止并发插入绕过判定。

**需实现方补齐（B4）** —— 已由本次实现完成
- 存储层 `TenantRepo::{list_page, count, update_name, delete_if_empty}`。
- `platform-admin`：`handlers/tenants.rs` + `router.rs` 注册 5 条路由并**同步加入 `ADMIN_ROUTES`**（配套用例 `tenant_management_routes_are_registered` 锁定）。

### 5.4.1 租户显式级联删除（BE4，2026-10-27 冻结）

> 在 §5.4「仅空租户可删」之上新增**显式**级联通道；不传 `cascade` 时行为完全不变。

**端点**

| 方法 | 路径 | 说明 |
|---|---|---|
| DELETE | `/api/v1/tenants/{id}?cascade=true&confirm=<id>` | 删除租户及其全部依赖行；**先**归档 `audit_logs` |

**查询参数**
- `cascade`：缺省 / `false` ⇒ 走 §5.4 原语义（仅空租户，非空 409）；`true` ⇒ 显式级联。
- `confirm`：`cascade=true` 时**必填**，且必须与 `{id}` **逐字符完全一致**（大小写、空白都算不同），否则 **400**。

**错误码**
- `default` 租户 ⇒ **409**（两个通道一致；判定在 `confirm` 校验之前）。
- `cascade=true` 且 `confirm` 缺失/不一致 ⇒ **400**。
- `cascade=true` 且 `audit.archive_dir` 为空 ⇒ **409**，message 含 `archive_dir`，提示先配置归档目录。读取 `state.hot.current().audit.archive_dir`（**热配置**，无需重启生效）。
- `{id}` 不存在 ⇒ **404**（在创建归档文件之前判定，不留空文件/目录）。
- 归档写盘失败（目录不可建 / 不可写）⇒ **500**，且**不删除任何行**。
- 删除事务中任一步失败 ⇒ 整体回滚，按数据库错误返回（500）。

**归档（先归档、后删除）**
- 该租户**全部** `audit_logs`（不受保留期限制）按 `id ASC` 分批（每批 500 行）写入**同一个** CSV，复用 `platform-storage::ArchiveWriter`，列序 = §17.2 冻结表头。
- 文件位置：`<audit.archive_dir>/tenant-<sanitized id>/audit-archive-<utc>.csv`。每租户独立子目录，避免覆盖保留任务的 `audit-archive-*.csv`；`<sanitized id>` 中非 `[A-Za-z0-9_-]` 字符替换为 `_`（防路径穿越）。
- 即使该租户没有审计行也会生成仅含表头的文件（`archive.rows = 0`），作为「没有行被丢弃」的证据。
- 归档失败 ⇒ 整体取消，不进入删除。

**删除顺序（单事务）**

`column_masks → admin_changes → tool_usage_daily → role_grants → tool_policies → settings → audit_logs → api_keys → external_mcp_targets → datasources → mask_policies → tenant_tags → users → tenants`

> **2026-11-09 修订**：本次纳入 4 张表。`mask_policies` 必须排在 `datasources` 之后——`datasources.mask_policy_id` 为 `ON DELETE RESTRICT`，先删策略会失败。详见 §5.4.2。

**响应 `data`**（仅 `cascade=true`；非级联仍为 `null`，与旧版一致）

```json
{
  "tenant_id": "acme",
  "archive": {
    "path": "/var/lib/platform/audit-archive/tenant-acme/audit-archive-20261027T101500Z.csv",
    "rows": 42
  },
  "deleted": {
    "tool_usage_daily": 0,
    "role_grants": 2,
    "tool_policies": 3,
    "settings": 1,
    "audit_logs": 42,
    "api_keys": 0,
    "external_mcp_targets": 0,
    "datasources": 1,
    "mask_policies": 2,
    "tenant_tags": 4,
    "column_masks": 5,
    "admin_changes": 3,
    "users": 4,
    "tenants": 1
  }
}
```

- `deleted` 每张表都出现（含 §5.4.2 新增的 4 张；无行时为 `0`，不省略）；`archive.rows` 等于 `deleted.audit_logs`。
- `tenants` 恒为 `1`（成功删除）。

**运行时副作用**
- 删除前取出该租户的 `datasources.id` 列表；事务提交后逐个 `DataSourceRegistry::remove`，只移除本租户的 handle（id 全局唯一）。
- 审计留痕：`tracing::warn!` 记录 `tenant` / `caller`（JWT 的 user id，缺省 `-`）/ `archived_rows` / `archive` / `deleted` counts。**不新增表**。

**授权**：不变 —— `tenant:manage` ∧ 调用者租户 == `default_tenant`（否则 403）。

**并发语义**：事务内先对 `tenants` 行取 `FOR UPDATE`，加锁后 FK 表上的并发插入会等待并最终因父行消失而失败；`audit_logs` / `settings` 等无 FK 表在归档与删除之间若被并发写入，这些行会被删除但不在 CSV 中（与 §17 保留任务「归档窗口」同类语义，不额外加锁）。

**需实现方补齐（BE4）** —— 已由本次实现完成
- 存储层：`TenantRepo::delete_cascade`（返回 `TenantCascadeCounts`，未知租户返回 `None`）、`AuditRepo::fetch_all_for_tenant`（id 游标分批）。`delete_if_empty` 的判空集合与派生数据清理按 §5.4.2 扩展（2026-11-09）。
- `platform-admin`：`handlers/tenants.rs::delete` 按 `cascade` 分支；路由不变（仍为 `DELETE /api/v1/tenants/{id}`）。

### 5.4.2 租户删除的新增表清理（2026-11-09 冻结，additive）

**背景**：`012_admin_changes.sql` / `014_column_masks.sql` / `017_datasource_tags.sql` / `019_mask_policies.sql` 新增的表未进入 §5.4 的判空集合与 §5.4.1 的级联清单；只有策略或变更记录的租户会被判为「空」，级联后会留下 `column_masks` / `admin_changes` 孤儿行。

**判空（`DELETE` 不带 `cascade`）**
- 在 §5.4 原有 9 张表之外，`mask_policies`、`admin_changes` 任一有行 ⇒ **409**。
- `column_masks`、`tenant_tags` 是派生数据（随数据源写入 / 注册产生），**不参与判空**，避免历史孤儿行把租户永久锁死；级联时显式清理。
- 取舍理由：策略集是用户显式配置、变更记录是审计历史，静默删除不可接受；派生数据无独立管理入口，可由数据源重建。
- 非级联路径也必须在同一事务内清理该租户的 `column_masks`（无外键，不会随 `tenants` 行删除）；`tenant_tags` 由 `ON DELETE CASCADE` 处理。

**级联（`cascade=true`）**
- 删除顺序按 §5.4.1（含本次新增 4 张表）。
- `column_masks`、`admin_changes` 无外键，必须显式 `DELETE ... WHERE tenant_id = $1`；`mask_policies`、`tenant_tags` 虽有 `ON DELETE CASCADE`，仍显式删除并计数，避免依赖隐式行为。
- `mask_policies` 在 `datasources` 之后删除（`ON DELETE RESTRICT`）。
- 响应 `deleted` 新增 `column_masks` / `admin_changes` / `mask_policies` / `tenant_tags` 四个整数键；无行时为 `0`。
- 存量孤儿 `column_masks` 由一次性数据清理迁移删除（`datasource` 已不存在的行，取号 `020`）；`admin_changes` 属审计历史，不自动清理。

**兼容性**
- 端点、查询参数、错误码不变。
- `cascade=false` 的 409 集合扩大：只影响「仅有策略集 / 变更记录」的租户（此前会被误删）。
- `cascade=true` 响应仅新增 4 个键，既有键含义不变；旧客户端忽略未知键即可。
- 不新增表、不改现有列。

**验收与反向用例**
- 只有 `mask_policies` 的租户：默认删除 ⇒ 409；`cascade=true` ⇒ 策略、标签、掩码、变更记录均无残留。
- 删除数据源后 `column_masks` 无残留；同租户同 id 重建数据源不继承旧掩码。
- 反向：去掉任一新增的 `EXISTS` / `DELETE` ⇒ 对应用例立即变红。

## 6. 运行端口

- `3000` 管理 API（`/api/v1/*`，platform-admin 挂载）
- `3001` MCP Streamable HTTP（rmcp，协议版本见 §6.1）
- `127.0.0.1:15020` Prometheus `/metrics`，指标前缀 `platform_`
- `8080` 容器内 nginx（单镜像部署）：SPA + `/api`、`/mcp` 反向代理。**2026-10-27（CI5b-1a）起**镜像以非 root（UID/GID 10001）运行，故由 `80` 改为非特权端口 `8080`；宿主/compose 仍映射 `8080`，k8s Service 仍为 `app:80` → `targetPort: 8080`。进程自身的监听端口（3000 / 3001 / 15020）不变。

## 6.1 MCP 协议版本（2026-11-04 收口，重要）

> **兼容性说明（2026-11-04，仅文案订正）**：本次修订只把本节同步到**已落地**的实现，不改 wire 形状、错误码或端点；`2026-07-28` 客户端的请求/响应字段与补头行为不变。

**当前实现**：`3001` 由官方 `rmcp` 3.8 提供，连接时**自动协商**；`KNOWN_VERSIONS` = `2024-11-05 / 2025-03-26 / 2025-06-18 / 2025-11-25 / 2026-07-28`。`rust-mcp-sdk` / `rust-mcp-axum` 已整体移除，服务端与联邦客户端均走 `rmcp`（见本节末「旧实现下线」）。**本仓实测覆盖 `2025-06-18` 与 `2026-07-28` 两版**；其余三版来自 rmcp 的 `KNOWN_VERSIONS`，未在本仓单独跑用例。

两种线上形态：
- **`2026-07-28`（当前稳定规范，无状态）**：握手为 **`server/discover`**（返回 `capabilities` + `serverInfo` + `supportedVersions`），**没有 `initialize`**；每个请求必须带 `Mcp-Method: <method>` 头，`params._meta` 必须含 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`；rmcp 另要求 `MCP-Protocol-Version` 头，网关已按 `_meta` **自动补头**，客户端零改动。
- **`2025-06-18` 及更早（有状态）**：`initialize` → `mcp-session-id` → `notifications/initialized`（202），后续请求带会话 id；网关在会话建立时**钉住凭据**，换 token 即 403（第 2 条）。

> **口径（不变）**：`2026-07-28` 是 MCP **当前稳定规范**（第 5 版，无状态），**上一稳定版是 `2025-11-25`**；旧口径「草稿协议」「主流客户端只用 2025-06-18」均已过时。

**历史（2026-10-15，已作废）**：迁移前的 `rust-mcp-sdk` 2.0 **只支持 `2026-07-28`**，其它版本返回 `400 -32022 Unsupported protocol version`（`supported` 只有 `["2026-07-28"]`）；该限制随 2026-11-04 迁移 `rmcp` 消失，此段仅作背景保留。

**影响**：旧协议客户端不再被拒连——`2025-06-18` 走有状态会话，`2026-07-28` 走无状态请求；两类的请求头要求见上。

**决策（2026-11-04 更新，取代 2026-10-14 的选项 A；迁移已完成）**：为兼容仍停留在 `2025-06-18` 的客户端，**迁移官方 `rmcp` 3.x**——`KNOWN_VERSIONS` = `2024-11-05 / 2025-03-26 / 2025-06-18 / 2025-11-25 / 2026-07-28`，连接时**自动协商**。迁移已于 2026-11-04 完成（`progress.md` §7 #67–#79），`3001` 现由 rmcp 提供；自研 JSON-RPC 薄层（原选项 C）仍不排期。

- **兼容性说明（迁移前冻结，现行有效）**：
  1. `2026-07-28` 在 rmcp 下要求 **`MCP-Protocol-Version` 头与 `_meta.protocolVersion` 同时存在**，比迁移前实现（只要求 `Mcp-Method` + `_meta`）严格 —— 网关入口须按 `_meta` **自动补头**，保证既有客户端零改动；否则现网 2026 客户端会 400。
  2. `2025-06-18` 为**有状态会话**（`initialize` → `mcp-session-id` → `notifications/initialized`）。身份在 rmcp 中是**逐请求**读取的，网关必须在会话建立时钉住 `TenantContext`，后续凭据不一致即拒绝，禁止跨租户复用会话 id。
  3. 迁移后不再返回 `-32022 Unsupported protocol version`；未知版本由 rmcp 协商失败处理。
  4. **入口 `Host` 白名单（2026-11-04 冻结）**：rmcp 默认只接受 loopback `Host`（`localhost` / `127.0.0.1` / `::1`），其它 `Host` 一律返回 **403**（`Forbidden: Host header is not allowed`，防 DNS rebinding）——**与令牌无关**。经反向代理 / 自定义域名（如 `ai.scduan.com`）部署时，必须用 `PLATFORM_MCP_ALLOWED_HOSTS`（§7）把实际 `Host` 加入白名单；**不支持关闭校验**。`Origin` 白名单默认空（不做 Origin 校验）。
- **依据**：spike 实测（rmcp 3.8.0，2026-11-04）见 `docs/spike-rmcp.md`——三项验证均通过（认证可挂中间件 + `Parts.extensions`、2025-06-18 全链路、测试改动面）。
- **灰度期双栈（2026-11-04 新增，2026-11-04 演进）**：迁移期曾在 `3001` 之外用 `mcp.rmcp_http_addr`（env `PLATFORM_RMCP_HTTP_ADDR`）并行起 rmcp 监听。
- **默认实现切换（2026-11-04 冻结）**：`mcp.http_addr`（`3001`）**改由 rmcp 提供**（支持本节全部版本）。
- **旧实现下线（2026-11-04 收口）**：迁移期短暂存在的回滚监听 `mcp.legacy_http_addr` / `PLATFORM_LEGACY_MCP_HTTP_ADDR` **已移除**；不存在旧协议端口。需要回滚时退回上一镜像标签（其 3001 仍为旧实现）。服务端与联邦客户端**均已使用 `rmcp`**：`rust-mcp-sdk` 与 `rust-mcp-axum` 依赖已整体移除，旧 `handler.rs` / `transport/{http,stdio}.rs` / `sdk_auth.rs` 随之删除；MCP 面认证改为 `middleware::mcp_auth::CompositeMcpAuth`（JWT + `pk_`，每请求复核）。
  - 兼容性：`2026` 客户端仍需 `MCP-Protocol-Version` 头与 `_meta` 同时存在 —— 网关入口自动补头（§6.1 第 1 条），现有客户端零改动；不再返回 `-32022`；`2025-06-18` 走有状态会话且钉租户（第 2 条）。

## 7. 环境变量覆盖（BE-17 `main.rs`，2026-10-14 冻结）

`config/default.yaml` 保持"本地 `cargo run -f config/default.yaml` 直接可启"不变（`database.url` 为 localhost）。
BE-17 在 `AppConfig::from_file` **之后**按以下**白名单**做环境覆盖（不动冻结的 platform-core）：

| 环境变量 | 覆盖字段 | 说明 |
|---|---|---|
| `DATABASE_URL` | `database.url` | 容器内指向 `db:5432` |
| `PLATFORM_STATS_ADDR` | `stats.addr` | 容器内设为 `0.0.0.0:15020`，否则只监听容器回环，host 端口映射抓不到 |
| `PLATFORM_SERVER_ADDR` | `server.addr` | 可选 |
| `PLATFORM_MCP_HTTP_ADDR` | `mcp.http_addr` | 可选 |
| `PLATFORM_MCP_ALLOWED_HOSTS` | `mcp.allowed_hosts` | **2026-11-04 新增**：逗号分隔的 `Host` 白名单（缺省 `localhost,127.0.0.1,::1`；可写 `host:port`）。反代 / 自定义域名部署必须加入实际 `Host`，否则 MCP 返回 **403**（与令牌无关）；空值视为未设置。 |
| `PLATFORM_RUNTIME_ROLE` | `runtime.role` | **2026-10-30 新增（P2b）**：`all` / `control` / `data`（大小写不敏感）；非法值启动即失败，不静默回退 `all`。用于让同一个镜像按 Deployment 切角色，无需为每个角色维护一份 ConfigMap。 |
| `PLATFORM_TIMEZONE` | `platform.timezone` | **2026-11-06 新增**：IANA 时区名（如 `Asia/Shanghai`），缺省 `UTC`；非法名称启动即失败。是唯一时区来源，见 §39。 |
| `PLATFORM_MCP_PRIVILEGED_WRITE_ENABLED` | `mcp.privileged_write_enabled` | **2026-11-06 新增**：特权写总闸（§20 四道门的第一道）。`1` / `true` 开，`0` / `false` 关（大小写不敏感），空值视为未设置；**其他取值启动失败**（不做静默回退）。缺省 `false`；单独打开不会暴露 `execute_statement`，还需数据源、`db:write` 与显式策略三道门。 |
| `PLATFORM_MCP_SESSION_TRANSACTIONS_ENABLED` | `mcp.session_transactions_enabled` | **2026-11-06 新增**：会话事务（§20.5）子开关，取值规则同上，缺省 `false`。只影响写工具的 `BEGIN` / 事务句柄；进程内状态，**多副本必须保持关闭**。 |

`PLATFORM_JWT_SECRET` 已由 `${VAR}` 占位符在 platform-core 内展开，无需在此重复。
未设置的环境变量不改变配置；覆盖后仍要跑一次 `validate()`。

**启动行为开关（不改配置字段，2026-10-27 / CI5b-3 新增）**：

| 环境变量 | 取值 | 说明 |
|---|---|---|
| `PLATFORM_ALLOW_SCHEMA_AHEAD` | `1` / `true`（缺省关闭，C2，2026-10-28） | 库中已应用、但本二进制**没有**的迁移版本默认会让启动**失败**（回滚部署守卫，§19.2）；置位时只 `warn!` 并继续。其它取值视为未设置。 |
| `PLATFORM_TRUST_PROXY` | `1` / `true`（缺省关闭，A4，2026-10-28） | 登录限速取 `X-Forwarded-For` 最左合法 IP 而非 TCP 对端地址（§4.1 / §19.3(b)）。**仅在确有受信反向代理时开启**，否则客户端可伪造 IP 绕过限速。 |
| `PLATFORM_SKIP_MIGRATE` | `1` / `true`（缺省关闭） | 跳过启动时的迁移与「默认租户」种子，改为由 `platform-cli db migrate`（Kubernetes 里是 Helm `pre-install/pre-upgrade` Job）前置完成 —— 这是多副本 / HPA 的前提。**跳过不等于信任**：启动时仍比对 `_sqlx_migrations`，有未应用的迁移就拒绝启动（宁可 CrashLoop，也不带着旧表结构对外服务）。`ensure_bootstrap_admin` 不受影响（幂等，未设环境变量时只有一次 SELECT）。 |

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
    // §41 另增 inspect_metadata；签名与出参以 §41 为准。
}

pub struct DataSourceHandle;  // Clone
impl DataSourceHandle {
    pub fn id(&self) -> &str;
    pub fn db_type(&self) -> DatabaseType;
    pub fn readonly(&self) -> bool;
    pub fn allowed_schemas(&self) -> &[String];
    pub fn fingerprint(&self) -> &str;              // M8-BE5，见 §9.5.1
    pub fn key_version(&self) -> Option<i32>;       // M8-BE5，见 §9.5.1
    pub fn adapter(&self) -> Arc<dyn DatabaseAdapter>;
}

pub fn fingerprint(spec: &DataSourceSpec, key_version: Option<i32>) -> String; // M8-BE5
pub fn needs_reload(existing: &DataSourceHandle, desired: &str) -> bool;      // M8-BE5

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
    // §48.1：请求路径只读的后台快照（纯内存，无 I/O）；register/remove 会清空对应条目
    pub fn cached_health(&self, id: &str) -> Option<HealthReport>;
    pub fn record_health(&self, id: &str, report: HealthReport);
    pub async fn register_from_spec(&self, spec: &DataSourceSpec, resolver: &dyn CredentialResolver) -> Result<DataSourceHandle, PlatformError>;
    // M8-BE5：由调用方（对账循环）提供指纹与持久化 key_version，重建时替换同 id handle
    pub async fn register_from_spec_with_fingerprint(&self, spec: &DataSourceSpec, resolver: &dyn CredentialResolver, fingerprint: String, key_version: Option<i32>) -> Result<DataSourceHandle, PlatformError>;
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

base 工具名：`list_schemas`、`list_tables`、`describe_table`、`execute_query`、`sample_data`、`search_schema`，以及增补的 `search_schema_page`（§8.4）、`inspect_metadata`（§41）、`sample_tables`（§42）、`table_stats`（§43）与 `schema_snapshot`（§44）。

> **第 1 批增补（2026-11-06 冻结）**：新增第 7 个 per-data-source 工具 `<ds>_search_schema_page`（§8.4），以及**全局工具** `gateway_status`（无 `<ds>_` 前缀，§8.5）。原 6 个工具的名称、入参、返回形状不变。
>
> **2026-11-09 增补**：新增第 8 个 per-data-source 工具 `<ds>_inspect_metadata`（§41）、第 9 个 `<ds>_sample_tables`（§42）、第 10 个 `<ds>_table_stats`（§43）与第 11 个 `<ds>_schema_snapshot`（§44）；`BASE_TOOLS` 由 7 个增至 11 个。

### 8.3 `allowed_schemas` 生效语义（M11 B1，2026-10-28 冻结）

> 本节**修订** §8.2 的 `guard_sql` 签名（新增 `allowed_schemas` 入参），并补齐 §15.1 预检的一致性；其余条款不变。
> 只冻结既有字段 `allowed_schemas` 的语义，**不新增字段 / 错误码**。

```rust
/// 只读 SQL 守卫：单语句 + AST 白名单（仅 Query/Explain/Show）+ 关系级 schema 检查。
pub fn guard_sql(db: DatabaseType, sql: &str, allowed_schemas: &[String]) -> Result<(), PlatformError>;
```

**语义**

1. **空列表 = 不限 schema**（与 `guarded_schema` 既有语义一致），但**系统 schema 默认拒**：
   PG `pg_catalog` / `information_schema` / `pg_toast`；MySQL `mysql` / `information_schema` / `performance_schema` / `sys`；
   SQLite 无系统 schema。**例外（§49）**：`information_schema` 在空列表下允许只读访问；
   其余系统 schema 仍需显式写入 `allowed_schemas` 才放行；非空列表下 `information_schema` 同样需显式列入。
2. **非空列表**：AST 中每个**限定名**的 schema 必须逐字匹配列表，否则 `SqlRejected`。
   限定名按 `schema.table` 释义；MySQL 三段 `db.schema.table` 取**倒数第二段**。
   带引号的标识符按去引号后的值比较（`"public"."t"` 等价 `public.t`）。
3. **未限定名**（`FROM users`）跟随连接的 `search_path` / 当前库，服务端**不做静态解析**——
   `SET` 不是只读语句，调用方无法在单次调用中改写 `search_path`。
4. 检查**递归覆盖** CTE、子查询、JOIN 以及 `EXPLAIN` 内的关系（同一访问器，无旁路）。
5. `list_schemas` / `search_schema` 只返回白名单内的 schema（空列表 = 全部非系统 schema，与现状一致）；
   `list_tables` / `describe_table` / `sample_data` 的 `schema` 参数沿用 §8.1 `guarded_schema`，
   **三个方言一致**。**默认值解析（2026-11-06 修订）**：省略 `schema` 时按
   「`allowed_schemas[0]` → 方言默认」取值；方言默认 = PG `current_schema()`（跟随 `search_path`）、
   MySQL `DATABASE()`、SQLite `main`。显式值仍须在白名单内，否则 `Forbidden`。
   MySQL 在 `allowed_schemas` 为空且 `DATABASE()` 为 NULL（连接未指定库）时，省略 `schema` 的目录类工具
   返回 `BadRequest`，消息以 `missing_default_schema` 开头（见 §47.2）。
   兼容性：未配白名单的存量数据源行为不变（PG `public` / SQLite `main`）；仅修复配了非 `public`
   白名单或自定义 `search_path` 时「省略即 403 / 查空」的问题。无新增字段 / 错误码。
6. **预检一致**：`POST /api/v1/mcp/sql/precheck`（§15.1）用同一份 `guard_sql` 与该数据源的
   `allowed_schemas`，预检放行的语句不会在 `execute_query` 因 schema 被拒。
7. 错误码不变，仍为 `SqlRejected`，新增 reason 文本 `schema \`<name>\` is not allowed`。
8. **schema 不存在（2026-11-06 增补；同日 v2 修订）**：`list_tables` / `describe_table` / `sample_data` 对**解析后的 schema**（省略时的默认值，或显式传入值）查询 catalog；不存在则返回 `BadRequest`，消息以 `missing_schema` 开头；schema 存在但为空 → 正常返回空结果。显式值仍**先**过 §8.1 `guarded_schema` 白名单（不在白名单 → `Forbidden`，先于存在性判定）。判定必须查 catalog（PG `pg_namespace`、MySQL `information_schema.schemata`、SQLite `PRAGMA database_list`），不得用「表数为 0」代替。**兼容性（v2）**：v1 只在默认 schema 缺失时报错，显式不存在的 schema 返回空数组 / 空结构；v2 起显式与默认同口径，统一报 `missing_schema`。只改变错误路径，合法请求的返回形状不变。
9. **`search_schema` 去重（缺陷修复，2026-11-06）**：表名命中时每个 `(schema, table)` 仅返回一条 `match_type = "table"`；列名命中时每个 `(schema, table, column)` 返回一条 `match_type = "column"`；同一表可同时出现一条 table 与多条 column。返回仍为数组，字段不变，**条数会减少**。
10. **结果上限与过滤顺序（2026-11-09 冻结，缺陷修复）**：`search_schema` / `search_schema_page` 的 `allowed_schemas` 过滤必须在 `LIMIT` / 分页之前生效（SQL 侧或流式过滤），**不得先取固定 1001 行再在内存过滤**——否则不可见 schema 的匹配行会挤掉可见结果并造成静默漏报。取消 `LIMIT 1001` 硬上限。旧 `search_schema` 为便捷入口，固定返回**去重后的前 200 条**（`schema, table, column, match_type` 排序）；需要完整结果时使用 `search_schema_page`。200 条是显式上限，不随工具策略变化。
    兼容性：旧 `search_schema` 自 2026-11-06 实现起即最多 200 条，本次只把该事实写进契约；1001 行源上限从未在契约中声明，删除它不改变 wire 形状。

**兼容性**：未配置 `allowed_schemas`（默认空）的存量数据源，唯一可见变化是 `execute_query` 不能再直接读系统 schema；
确有需要时把该 schema 加入白名单即可。SQLite 数据源若配置了 `allowed_schemas`，其可取值是 `main` / `temp` 等附库名，
填 `public` 会被拒（此前被静默忽略）。

**本期不覆盖（记入 `progress.md` §7）**：MySQL `SHOW … FROM <schema>` 的 scope 名在 AST 里不是 relation，本批不检查。

### 8.4 `search_schema_page`（第 1 批，2026-11-06 冻结，additive）

- 工具名：`<ds>_search_schema_page`（第 7 个 per-data-source 工具）。
- 入参：`{ keyword: string, cursor?: string|null, limit?: integer }`；`limit` 缺省 **200**，clamp 到 `[1, 1000]` 与策略上限的较小值。
- **完整性（2026-11-09 修订）**：必须先应用 `allowed_schemas` 再分页；禁止使用固定源行上限（如 `LIMIT 1001`）。`limit` 的 `[1, 1000]` 上限只约束**单页条数**，不约束可翻取的总量。
- `truncated` 按「本页之后是否还有匹配」判定（多取一行），不得用被截断的 `total` 推断；`next_cursor` 仅在 `truncated=true` 时非 `null`。
- 出参：`{ matches: SearchResult[], truncated: boolean, next_cursor: string|null }`；`matches` 的字段与 `search_schema` 完全一致，去重规则同 §8.3 #9。
- 游标语义同 §19.1.1：TTL 600s、`OFFSET` 重放、best-effort、非快照一致；数据变化可能重复 / 漏行。
- 旧 `search_schema` 保持数组形状，不新增字段；新工具是它的分页版本。
- 分页排序固定为 `schema, table, column, match_type`；`column` 为 `null` 的 table 命中排在列命中之前（按列名字典序）。

### 8.5 `gateway_status`（全局工具，第 1 批，2026-11-06 冻结）

`gateway_status` 是 `§8.2` 工具命名约定的**显式例外**：不带 `<ds>_` 前缀，不依赖任何数据源。

**可见性**

- 必须在**零数据源**时出现在 `tools/list`；这是它存在的核心场景。
- 不受按数据源策略禁用（否则「所有工具被禁用」时连诊断入口都没有）。
- `tools/call` 必须在按 `<ds>_` 前缀路由**之前**识别它，不能走 `split_tool_name`。
- 权限：租户内 `tool:call`；作用域是调用者本租户，返回体中不出现其它租户的数据源 id / 名称。
- `GET /api/v1/mcp/tools` 镜像同样返回它；`POST /api/v1/mcp/tools/gateway_status/call` 走同一实现。

**入参**：无（可忽略 `confirm`）。

**出参**

```json
{
  "tenant_id": "default",
  "build_version": "0.0.x",
  "features": ["max_bytes", "next_cursor", "default_schema", "gateway_status", "server_version"],
  "scope": "key",
  "datasource_total": 0,
  "datasource_visible": 0,
  "datasources": [
    { "id": "test", "db_type": "mysql", "server_version": "5.5.62" }
  ],
  "tool_total": 0,
  "tool_disabled": 0,
  "tool_denied": 0,
  "reason": "no_datasource"
}
```

- `scope`（2026-11-06 增补，additive）：`key` = 调用者绑定了显式数据源（API Key 的 `datasource_ids` 非空），统计只覆盖这些已存在的数据源；`tenant` = 未绑定（本租户全部）。**统计不得包含作用域外的资源**，否则数据源级 Key 可推断租户内不可见资源的存在性与规模。
- `datasource_total` = 作用域内**已存在**的数据源数；`datasource_visible` = 其中通过 `datasource` 授权者；`tool_*` 也只统计作用域内的数据源。
- `datasources`（2026-11-16 增补，additive）：作用域内**通过 `datasource` 授权**的数据源数组，每项
  `{id, db_type, server_version}`。`server_version` 为 **best-effort**（PG `current_setting('server_version')` /
  MySQL `VERSION()` / SQLite `sqlite_version()`），取不到时为 `null`；不可见 / 作用域外的数据源不得出现
  （与计数同口径，防止推断资源存在性）。版本按 `DataSourceHandle` **进程内缓存**，TTL **300s**
  （`DEFAULT_SERVER_VERSION_TTL`）：TTL 内复用；过期后下一次调用重新探测并刷新，取到新值（含 `null`）后
  重新计时；探测失败时若有旧值则继续返回旧值（stale-while-error）且不更新时间戳，后续调用继续重试；
  连接池重载 / 重建（新 Handle）重置缓存。无新增配置项。
- `scope = key` 且绑定的 id 全部不存在 ⇒ `reason = datasource_not_found`（不退回 `no_datasource`，也不泄露租户其它资源）；`scope = tenant` 且本租户无数据源 ⇒ `no_datasource`。

- `features` 的值逐项冻结、**只增不改名**：`max_bytes` / `next_cursor` / `default_schema` / `gateway_status` /
  `server_version`（2026-11-16 新增，表示 `datasources[].server_version` 可用）。
  **只列当前构建已实现的能力**：未落地的值不得提前宣告；`max_bytes` 在预算能力落地后加入。
- `tool_total` 仅统计 **11 个只读 base 工具**（含 `search_schema_page` / `inspect_metadata` / `sample_tables` / `table_stats` / `schema_snapshot`），不含 `execute_statement` 与 `gateway_status` 自身；`tool_disabled` / `tool_denied` 同口径。
- `reason`：`ok` / `no_datasource` / `datasource_not_found` / `all_tools_disabled` / `all_tools_denied`；前两者按 `scope` 互斥（`key` → `datasource_not_found`，`tenant` → `no_datasource`），其余按顺序。
- `datasource_not_found` 表示 Key 绑定了具体 id，但这些 id 已删除 / 不属于本租户；不得借 `reason` 暗示作用域外资源是否存在。
- `build_version` 与 `serverInfo.version` 保持一致；`serverInfo.instructions` 提示「若过滤后看不到任何 `<ds>_` 工具，请调用 `gateway_status`」。

---

# 冻结接口约定 v2 增补（优化批次）

> 2026-10-14 冻结。**v1 全部条款继续有效**，以下为新增/变更项；实现与本增补不符的以本增补为准。
> 依据：`docs/optimization-plan.md`（决策 D1/D2/D3/D4/D5 见其 §6）。

## 9. 凭证加密（P0）

### 9.1 主密钥
- **主密钥来源（优先级）**：`PLATFORM_MASTER_KEY`（环境变量，**非空**时优先）→ `PLATFORM_MASTER_KEY_FILE`（文件**路径**，内容 `trim` 后按 base64 解码）。两者均为 **base64 编码的 32 字节**，**至少须提供其一**。
- 二者皆空 / base64 非法 / 解码后长度 ≠ 32B / FILE 不可读 ⇒ **启动失败（fail-fast）**，错误信息需含变量名与期望格式。
- **不自动生成、不降级为明文、不写入仓库。**
- **密钥代次（可选，2026-10-27 补）**：`PLATFORM_MASTER_KEY_VERSION`（正整数，缺省 `1`）声明 `PLATFORM_MASTER_KEY(_FILE)` 对应的密文版本：写入新密文时打标，解密时校验。非正整数 ⇒ 启动失败。用途：轮换到 vN 后，运行实例须声明 N，否则仍以 v1 校验、永远解不出新密文，§9.5.1 的「≤30s 生效」无法成立（BE5 真实轮换 E2E 实测发现，见 `platform-server/tests/reencrypt_reconcile.rs`）。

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

### 9.5 主密钥轮换 CLI（A2，2026-10-15 冻结）

`platform-cli credential reencrypt`：把旧版本主密钥加密的凭证在线重加密到新版本，无需导出明文。

```
platform-cli credential reencrypt --from-version N
    [--to-version M]
    [--old-key <b64> | --old-key-file <path> | $PLATFORM_MASTER_KEY_OLD | $PLATFORM_MASTER_KEY_OLD_FILE]
    [--new-key <b64> | --new-key-file <path> | $PLATFORM_MASTER_KEY | $PLATFORM_MASTER_KEY_FILE]
    [--tenant <T>] [--dry-run]
```

- **语义**：逐租户遍历数据源，对 `key_version == N` 的密文用**旧钥**解密、**新钥**重加密，写回 `credential_ref`（`encrypted` 变体）、`credential_enc`、`key_version` **三列一致镜像**。
- **键来源优先级**：旧钥 `--old-key` → `--old-key-file` → `PLATFORM_MASTER_KEY_OLD` → `PLATFORM_MASTER_KEY_OLD_FILE`；新钥 `--new-key` → `--new-key-file` → 标准 `PLATFORM_MASTER_KEY(_FILE)`（同 §9.1）。密钥**不落库**。
- `--to-version` 缺省 `N+1`；必须 `> --from-version`，否则 CLI 报错退出。
- **AAD** 仍绑定数据源 `id`（§9.2）：轮换改变密文，不改变绑定；换 `id` 解密必失败。
- **幂等**：再次运行在 `--from-version` 上找不到记录，报告 0 变更。
- 非 `encrypted` 凭证（`env`/`vault`/`k8s`/`inline`）与版本 ≠ N 的记录**跳过**，不改动。
- `--tenant` 缺省扫全部租户；`--dry-run` 只报告不写库。
- **轮换覆盖用户 TOTP（2026-11-30 additive）**：同一命令同时遍历 `users.totp_secret_enc`（`user-totp` scope，AAD = `{user.id}#user-totp`），版本匹配则用旧钥解密、新钥重加密写回；scope 不改写，`--dry-run` 同样报告。

### 9.5.1 轮换后连接池自愈（BE5，2026-10-27 冻结）

**问题**：`credential reencrypt` 是独立进程，只改库里的 `key_version` / 密文，运行中的 `platform-server` 连接池仍持有按旧密文建立的连接，原先必须重启才生效；且启动时只加载 `default` 租户的数据源。

**语义（冻结）**：
- `platform-server` 每 **30s** 对「**所有租户** 的 `status = enabled` 数据源」做一次对账；周期为**固定常量**（`reconcile::RECONCILE_INTERVAL`），不新增 YAML 配置项。
- 每个已注册数据源保存**连接指纹**：`key_version` + `credential_ref` 的稳定 JSON + `db_type` + `host` / `port` / `database` / `username` + `pool_config`（`max_connections` / `acquire_timeout_secs`）+ `readonly` + `allowed_schemas`（**排序去重后**参与，仅调整顺序不触发重建）。`name`、`statement_timeout_secs` 不参与指纹。
- 判定与动作：
  - 指纹变化、**新启用**、或启动时注册失败（registry 中无 handle）⇒ 重新解析凭证并重建连接池，替换 registry 中的 handle；旧 handle 及其在途引用释放后连接池随之关闭。
  - 数据源被**删除 / 禁用** ⇒ 从 registry 移除（旧 pool 关闭）。
  - 指纹未变 ⇒ 保持原 handle，不重连。
- **启动加载**改为「所有租户的 enabled 数据源」，并复用同一个对账函数；不再只加载 `default` 租户。
- **失败隔离**：列表查询失败 ⇒ 本轮**不做任何移除**（避免数据库抖动误删全部池），仅 `warn`；单源解析/建池失败或超时（30s/源）⇒ 仅 `warn` 并保留旧 handle（如有），不阻塞其他数据源。日志**不打印凭证或密文**。
- **生效时限**：轮换（或修改连接参数 / 启停）后 **≤30s** 自动生效，**无需重启**。

**指标**（在 `metrics::install` 中 describe）：
- `platform_datasource_pool_reload_total{datasource,outcome}`（counter）：`outcome = reloaded | failed | removed`；新建与重建都计入 `reloaded`。
- `platform_datasource_key_version{datasource}`（gauge）：当前生效的主密钥版本；`0` 表示凭证未加密（env/vault/k8s），`-1` 表示该源已从 registry 移除。

**兼容性**：`DataSourceRegistry::register_from_spec` 保持原签名与行为（自动由 `credential_ref` 推导指纹/版本）；新增 `register_from_spec_with_fingerprint` 供对账循环使用。`env` / `vault` / `k8s` / `inline` 凭证语义不变；不新增数据库迁移。

## 10. 工具治理（P1）

- 表 `tool_policies(tenant_id, datasource_id, tool_name, enabled BOOL, max_rows INT, timeout_secs INT, max_bytes BIGINT, confirm_required BOOL, qps INT, daily_quota INT, PRIMARY KEY(tenant_id, datasource_id, tool_name))`
  - `daily_quota` 为**本批新增列**（B2，2026-10-15 冻结），语义与判定见 §10.2。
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
- **工具入参 Schema**：为满足 §10 的 `{"confirm": true}`，各 base 工具的 `input_schema` 均新增可选的 `confirm: boolean`（`additionalProperties` 仍为 `false`）。
- `DatabaseTools` 新增 `with_policies(PolicyStore)` 构造器（**新增而非改签名**，§8.2 的 `new`/`list`/`call` 保持不变）。
- `PUT` 的业务校验：`max_rows`/`max_bytes`/`timeout_secs`/`qps`/`daily_quota` 若显式传 `0` 一律 **400**（省略即表示「不覆盖」；对 `daily_quota` 即「不限额」）。

### 10.2 每日配额 `daily_quota`（B2，2026-10-15 冻结）

> 依据 `docs/dev-plan-v2.md` §2 B2 与 `docs/optimization-plan.md` §2.1（「每工具限流…与日配额，超出返回规范错误码」）。本节省略项由实现方按此形状落地，不得自创字段名/错误码。

**配置字段**
- `tool_policies.daily_quota INT NULL`（§10 表新增列，迁移 **`008_daily_quota.sql`**，当前迁移最新为 `007_role_grants.sql`）。
- 语义：该 `(tenant_id, datasource_id, tool_name)` 在**一个自然日**内的最大**调用次数**。
- `NULL` = **不限额**（向后兼容，未配置行为与实现前完全一致）；`0` 非法（见 §10.1，PUT 返回 **400**）。

**计数表（本批新增；跨天靠新行自然重置，无需定时任务/清理作业）**
```sql
CREATE TABLE tool_usage_daily (
    tenant_id     TEXT   NOT NULL,
    datasource_id TEXT   NOT NULL,
    tool_name     TEXT   NOT NULL,
    day           DATE   NOT NULL,          -- 服务器 UTC 自然日
    count         BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, datasource_id, tool_name, day)
);
```
- **不设外键**（与 `tool_policies` / `audit_logs` 一致：删数据源不得被计数行阻塞）。
- 仓储提供单条**原子 UPSERT 自增**（`INSERT … ON CONFLICT … DO UPDATE SET count = tool_usage_daily.count + 1`），并返回当日自增后的计数供判定。

**判定点与计数语义**
- 位置与 QPS **同处** `McpRouter::dispatch` 的 `ToolGovernor::check`（`platform-admin` 的 `/call` 与 MCP 两种传输共用唯一入口，禁止各端另写一份）。
- **先校验后自增**：读取当日 `count`，若 `count >= daily_quota` ⇒ 拒绝（**不**自增）；否则原子自增并放行。
- 计数在**进入工具执行前**完成，故通过配额后下游失败/超时的调用**也计入**当日用量（与「限流拒绝不计数、通过限流即计数」的边界一致）。
- 与 QPS 的顺序：**先 QPS 后配额**（QPS 拒绝的调用既不计配额，也保持既有 429 `RateLimited` 语义）。
- 网关不直接依赖 `platform-storage`：配额读写经与 `AuditSink` **同法的注入式 sink**（如 `QuotaSink`），由 `platform-server` 装配时注入。

**错误码（新增，跨 crate 统一）**
- `platform-core` 新增 `PlatformError::QuotaExceeded(String)` → **HTTP 429**，`api_code == 429`（与 `RateLimited` 同族）。
- 消息须含定位信息与用量，例如：
  `daily quota exceeded for prod-pg/execute_query: 1000/1000 on 2026-10-15`
- `platform-gateway` 的 `GatewayError` 增加对应映射；`middleware::governance::is_rejection()` 把 `QuotaExceeded` 归入审计状态 `rejected`（与 `RateLimited` 一致）。

**HTTP/接口面**
- `GET /api/v1/mcp/tools/{name}/policy` 的合成策略新增 `daily_quota: number|null`（未配置为 `null`）。
- `PUT` 请求体新增可选 `daily_quota`；`0` → 400；省略 → `null`。
- **归属（串行，单 owner）**：`platform-core`（`ToolPolicy.daily_quota: Option<u64>` + 判定纯函数）→ `platform-storage`（迁移 + 原子自增仓储）→ `platform-gateway`（`ToolGovernor` 接入）；`platform-admin` 仅加 DTO 字段与 400 校验。

### 10.3 429 两面语义（2026-11-06 冻结）

- **REST 镜像**（`POST /api/v1/mcp/tools/{name}/call`）：HTTP **429** + `Retry-After: <seconds>`；envelope 的 `data` 带 `retry_after_secs` / `quota_remaining` / `reset_at`（不适用时为 `null`）。
- **MCP 端口**：JSON-RPC error 的 `data` 带同样三个字段；不依赖 HTTP 头（客户端可能不向模型暴露）。
- 同一次拒绝在两面的三个数值必须一致；`RateLimited` 与 `QuotaExceeded` 的 429 语义不变，仅补字段与响应头。
- 无配额的工具有 `quota_remaining = null`；`reset_at` 为 UTC RFC 3339 时间或 `null`。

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
- **`operation` 的 target 词表**（与 `Permission` 的 `Display` 一致，共 **9** 个）：
  `datasource:read`、`datasource:write`、`tool:call`、`audit:read`、`settings:manage`、`user:manage`、`role:manage`、`tenant:manage`、`db:write`。
  - `tenant:manage`（BE2，2026-10-17 冻结）：租户管理端点（§5.4）专用权限点；回退矩阵仅 admin 拥有。
  - `db:write`（M12，§20.3）：特权写工具专用；回退矩阵仅 admin。
  - `user:manage` / `role:manage`（M12 A2，2026-10-28，§21）：用户管理 / 角色授权专用；回退矩阵仅 admin。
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
- **端点权限**：`GET`/`PUT` 均需 `role:manage`（A2，2026-10-28 起；此前为 `settings:manage`，见 §21.1）。
- 授权表**启动时加载进内存**（`GrantStore`，ArcSwap），`PUT` 成功后即时刷新，请求路径不查库。
- `Permission` 由 `platform-auth` 迁至 `platform-core`（`platform-auth` 继续 re-export，路径不变）；原先无人调用的 `platform_auth::authorize(role, permission)` 保留为薄封装。

## 12. resources / prompts（P1，D3 决策：都做）

管理 API：
- `GET /api/v1/mcp/resources`、`POST /api/v1/mcp/resources/read`（body `{"uri": "..."}`）
- `GET /api/v1/mcp/prompts`、`POST /api/v1/mcp/prompts/{name}/render`（body `{"arguments": {...}}`）

MCP 侧需支持（`rmcp` 自动协商；`2026-07-28` 走 `server/discover`，`2025-06-18` 走 `initialize` 会话，见 §6.1）：`resources/list`、`resources/read`、`prompts/list`、`prompts/get`。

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
- **默认不得引入新的 npm 依赖**：该环境对 24h 内发布的包有供应链策略，新增依赖需重写 lockfile。**唯一已评审例外**：SQL 编辑器（TiSQLEditor + CodeMirror 6 + sql-formatter，2026-11-30 批准），依赖精确锁定并提交 lockfile，运行时许可均 MIT，详见 §15.3；其它 UI 优化仍只能用现有 `ant-design-vue` / `unocss` / `echarts` / `@ant-design/icons-vue`。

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

### 14.1 团队协作流程（2026-10-14 起生效；**2026-10-15 v2 批次生效**）

以下规则来自一次真实的多代理并行开发（§12 resources/prompts 批次），每条都由实际代价换来：

1. **产出必须落在 `/workspace`**。成员会话可能被隔离在 `.codebuddy/worktrees/bg-*`（系统级
   worktree 隔离），只写那里**不算交付**。写完须同步到 `/workspace` 再验证——
   在隔离 worktree 里跑测试等于自测空气。
   **交付机制**（本批实测）：在各自 worktree 生成 patch —— `git add -N . && git diff > p.patch` —— 再到
   `/workspace` `git apply p.patch`；**共享文件走 3-way merge，不得覆盖**；`backend/Cargo.lock` 以
   **`/workspace` 重新生成**为准（不在本地 worktree 生成）。
2. **汇报必须附真实命令输出**，「声称完成」一律不采信。本批出现过「零改动却报完成」与
   「编译不过却报全绿」。统一验收口径：`git status --short` 能看到自己新增的文件 +
   后端 `cargo fmt --check` / `clippy --all-targets -D warnings` / 相关 crate `cargo test` +
   前端 `corepack pnpm verify`。
   **标 done 前必须先落 `/workspace` 并附证据**：`git status --short` 可见自己改动 + 门禁输出；
   缺少落盘证据的 done 一律视为**未完成**，集成方有权重开。（本批 t16 在文档零改动的情况下被标
   done，后重开为 t18。）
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
   **（其中「集成方直接提交 `main`」的做法已由 #17 取代：一律走 PR，禁止直推 `main`。）**
7. **一个文件一个 owner**：需要两人改同一文件时，串行派发并等待完成事件，不要并行。
   **共享文件细则**：`platform-admin/src/dto.rs`、各 `Cargo.toml`、`backend/Cargo.lock` 被多人改动时
   **串行**处理并用 **3-way 合并**；`Cargo.lock` 只在交付树（`/workspace`）生成。
8. **收到「任务」先验证它真实存在**：确认 `ChannelTasks list` 里有该任务、且本文件里有对应的
   契约章节，两者缺一就**不要动代码**，回报文档 owner 澄清。理由：曾出现「任务创建事件已送达、
   但看板无该任务且契约章节不存在」的幽灵任务（§16.4「token 采样」），若照做会产出无人认领、
   无契约支撑的代码。**拒绝执行不存在的工作是正确行为，不是拖延。**
9. **文档准确性双向门禁**：`progress.md` / 契约里宣称「已实现」的每一项须有**代码路径佐证**
   （文件 / 路由 / 符号）；既禁**漏记**（已实现未写）也禁**反向漏记**（写了未实现）。发现不一致
   立即回报文档 owner 更正，**不得据错误文档动工**。本批两例：凭证加密漏记、用户管理 API 反向漏记。
   **代码落地后须在同一批回改受影响的「已知限制」段落**，避免文档滞后。（本批 §7.9/§7.10 因
   C1–C3 落地而过时，后由 t19 修正。）
10. **接单先验证前置假设**：任务里「XX 已就绪」属**待验证断言**，接单第一步用命令核实
    （`grep` / `ls` / 契约章节）；不成立即报阻塞，不空等、不按假设开工。
   **本批案例**：B1 任务写「后端 API 已就绪」，实际 `platform-admin` 无任何 `/api/v1/users*` 路由、
   `UserRepo` 无改角色/删除方法；接单方先核实（`grep` / `ls` / 契约章节）后才报阻塞，避免了空做。
11. **完成定义（DoD）**：① 变更落在 `/workspace`；② `git status --short` 可见新增/修改文件；
    ③ 贴**真实命令与输出**（后端 `cargo fmt --check` / `clippy --all-targets -D warnings` /
    相关 crate `cargo test`；前端 `pnpm verify`）；④ 涉及契约**已先冻结**；⑤ 频道一句话报
    「完成 + 命令结果」。
12. **越界即回退**；新增文件（如 `handlers/users.rs`、migration）动工前先在 §14.2 登记 owner。
13. **`tests/` 目录单一 owner**（本批 = 测试工程）；其余成员单测写在各自 `src` 的 `#[cfg(test)]` 内。
14. **契约单写者**：`docs/interfaces.md` 同一时刻只允许**一个**写者（本批 = 文档同步），
    他人只提供文本、**禁止并发编辑**。
15. **越界即回退（细化）**：`docs/**` 仅文档 owner 可改。本批出现非文档 owner 直接编辑
    `docs/progress.md`（**内容对、流程错**）；同类改动应把**文本交给文档 owner 落笔**，
    不要自己写该文件。
16. **等待用固定间隔，禁止累加**：需要等待 / 轮询（等服务就绪、等构建、等队友落盘）时，
    `sleep` 一律用**固定 30s**，**不得**随重试次数递增（加倍 / 指数退避）——累加会在多轮之后
    膨胀为近乎永久等待（"睡死"）。等待循环须有**明确的上限次数与超时退出**，超限即报阻塞，
    不得无限等待。
    理由：用户 2026-10-15 明确要求——等待间隔固定 30s，避免逐次累加导致最终睡死。
17. **一律走 PR，禁止直推 `main`**：所有改动（含 `docs/**`、`.cnb.yml`）一律经
    「开分支 → 推送 → 建 PR（`cnb pulls post-pull`）」交付，由评审合并；**不得**
    `git push origin main`。集成方只建 PR、**不代合并**，且**不得强推**。本条
    **取代 #6 中「集成方直接提交 `main`」的旧做法**。
    理由：用户 2026-10-15 明确要求——后续一律走 PR 合并，不得直推 `main`。

> **契约本身**（`platform-core` 对外类型 / 错误 / `authorize` 签名）如需变更，**先在群里提出**，由 CodeBuddy 更新本文件后再动代码。

### 14.2 本批次文件归属（2026-10-15 v2）

> 本批（dev-plan-v2）按当前花名登记，**一文件一 owner**；与 §14 的 v1 表冲突时**以本节为准**。未列出的范围沿用 §14 v1 归属；本批未开工的范围不派活。

| 范围 | owner |
|---|---|
| `backend/crates/platform-datasource/**`、`platform-server/src/main.rs`、`platform-cli/**` | 凭证后端 |
| `backend/crates/platform-admin/**` | 凭证后端（用户管理 API，t11） |
| `backend/crates/platform-storage/src/user.rs` | 凭证后端（t11） |
| `backend/crates/platform-storage/**`（其余，含 `migrations/**`） | 配额后端 |
| `backend/crates/platform-core/**`、`backend/crates/platform-gateway/**` | 配额后端 |
| `backend/crates/*/tests/**` | 测试工程（`tests` 单一 owner） |
| `frontend/**`（含 `router` / `i18n` / `api` / `e2e`） | 前端工程 |
| `docs/interfaces.md`、`docs/progress.md`、`docs/dev-plan-v2.md` | 文档同步 |
| `deploy/**`、`docker-compose*.yml` | 本批**无 owner**（未开工） |
| `README.md`、`.env.example` | 文档同步（本批由 t16 登记；文档/配置文本类型） |

### 14.3 批次复盘（2026-10-15 v2）

按主题记录本批（dev-plan-v2）暴露的问题（现象 → 触发规则 → 处置），供后续批次参考：

- ① **交付位置**：多成员改动滞留各自 worktree（核实时仅 2/5 进 `/workspace`）→ #1 / #2 → 强制落盘（patch + 3-way）后于交付树重跑门禁。
- ② **空标 done**：t16 文档零改动却标 done → #2 / #11 → 重开为 t18，要求先贴 `grep` / `git status` 证据。
- ③ **文档双向失真**：凭证加密「漏记」+ 用户管理 API「反向漏记」+ §7.9/§7.10 过时 → #9 → 分别由 t1 / t13 / t19 修正。
- ④ **共享文件冲突**：`dto.rs` / `Cargo.toml` / `Cargo.lock` 被多人改 → #7 → 串行 + 3-way 合并，`Cargo.lock` 于交付树重生成。
- ⑤ **等待累加睡死**：等待间隔随轮次递增 → 多轮后退化为近乎永久等待 → #16 → 统一**固定 30s** + 上限次数/超时退出（用户 2026-10-15 要求）。
- ⑥ **直推 `main`**：收口时直接 `git push origin main`（多个提交）绕过评审 → #17 → 一律走 PR 合并、不代合并、不强推（用户 2026-10-15 要求）。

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

- **SQL 编辑器（2026-11-30 评审通过，additive）**：`ToolInvoker` 的 `sql` 字段由等宽 `<textarea>` 改为 TiSQLEditor（CodeMirror 6）组件，`defineAsyncComponent` 懒加载；只改变输入体验，`POST /mcp/sql/precheck`、执行、审计与权限契约**不变**。依赖精确锁定：`@tidbcloud/tisqleditor@0.0.6`、`@tidbcloud/codemirror-extension-themes@0.0.6`、`@tidbcloud/codemirror-extension-sql-autocomplete@0.0.7`、`sql-formatter@15.10.0` 及 `@codemirror/*` / `@lezer/highlight` peers；运行时许可 MIT。SQL 格式化按数据源方言（PG/MySQL/SQLite）处理**选中内容或整段 SQL**，普通编辑事务（可撤销），不改变补全/按需列加载/预检/执行契约。补全数据：P1 表名复用 `db://<ds>/tables` 资源；P2 列级补全使用 `GET /api/v1/datasources/{id}/schema`（§52，300s 缓存）：前端解析 FROM/JOIN 引用的表，按 schema 分组并以 `tables=` **按需**请求列信息（最多 100 表/请求），失败自动退回表名/关键字补全；表名来自 §53 `GET /api/v1/datasources/{id}/tables`（**所有 schema**，不含列）。适配层接口固定，评审或运行期不通过可回退纯 CodeMirror 6（见 `docs/sql-editor-plan.md §5.2`）。
- **SQL 执行历史（P3，2026-11-30）**：本地 `localStorage`，key `dai.sqlHistory.v1:<tenant>:<username>:<datasource>`；仅记录**实际工具调用**（含成功/失败），最多 50 条、单条 SQL ≤32KB；可查看并一键载入编辑器（不自动执行），清空只影响当前用户/数据源。无后端、审计或 wire 契约变化。
- **SQL 多标签草稿（P3，2026-11-30）**：本地 `localStorage`，key `dai.sqlTabs.v1:<tenant>:<username>:<datasource>`；最多 **10** 个草稿，活动页、草稿文本、**标题重命名（双击）与拖拽排序**均持久化；`execute_query` / `execute_statement` 共用同一数据源的草稿；关闭非空草稿需确认；草稿为明文本地存储，无后端 / wire 契约变化。
- **调用模板存 `localStorage`**（决策）：2.6 的「保存调用模板」按**浏览器本地**保存，
  `key` 形如 `dai.toolTemplates.v1`。理由：避免为一个联调便利功能新增表 + 端点 + 迁移；
  若将来需要团队共享，再按新表方案升级（届时补 15.4）。
- **预检调用**：仅当 `sql` **非空**时才打 `POST /mcp/sql/precheck`（§15.1 已说明空串会返回裁决式
  的 `allowed:false`，前端跳过可避免空输入就标红）；输入防抖 ≥300ms，网络错误不阻塞输入。
- 「生成客户端配置片段」必须提示协议版本（`rmcp` 自动协商五版；`2026-07-28` 需 `server/discover` + `Mcp-Method` + `_meta`，见 §6.1）与
  `resources/read` / `prompts/get` 需要 `Mcp-Name` 头（§12.2）。
- 2.3 的「错误分类展示」按 HTTP 码分类：400 参数/SQL 拒绝、403 授权、404 不存在、
  429 限流、5xx 服务端；每类给处置建议。

### 15.4 独立 SQL 编辑器（2026-12-01 增补，UI 约定）

- **路由** `/sql-editor`（左侧菜单「SQL 编辑器」），深链 `?ds=<datasource_id>` 自动选中该数据源。
- **权限**：`datasource:read` 可打开；执行只读工具沿用 `tool:call` 与数据源授权（跨租户 404）。本版只读，写工具入口不在本版（§20 四重门未接入）。
- **复用**：表名目录 §53、列元数据 §52、只读预检 §8.1、工具调用镜像 §15；**不新增 wire 端点**。
- **结果与历史**：结果形状/截断沿用 §19.1；执行历史仅存浏览器 `localStorage`（与 §15.3 同口径），不进审计（实际执行由工具调用审计覆盖）。
- **错误**：与调用面板一致，按 400/403/404/429/5xx 分类展示（§15.1）。

---

## 16. 欠账清理 / Agent 可靠性 / 前端基线（2026-10-14 冻结）

### 16.1 删除数据源时级联清理（对应 §7.8 欠账）

- 删除数据源（`DELETE /api/v1/datasources/{id}`）**必须同时清理**该源的：
  - `tool_policies` 中 `(tenant_id, datasource_id = 该源)` 的全部行；
  - `role_grants` 中 `kind = 'datasource'` 且 `target = 该源` 的全部行；
  - `column_masks` 中 `(tenant_id, datasource_id = 该源)` 的全部行（`014_column_masks.sql` 无外键；2026-11-09 增补）。
- **同一事务内**完成；清理失败则整个删除回滚并返回错误（不把「清理不干净」当成功）。
- 删除语句必须带 `tenant_id` 条件（`DELETE FROM datasources WHERE id = $1 AND tenant_id = $2`），不得只按 id 删除（2026-11-09 增补）。
- `role_grants` 里 `kind = 'tool'`（跨源）与 `'operation'` **不清理**。
- 说明：上述表仍**不设外键**（§10/§11 的理由不变），改用显式清理达成同等效果。
- 存量孤儿 `column_masks` 由一次性数据清理迁移处理（§5.4.2，`020`）；不改 wire 形状。
- **POST 别名（2026-12-01 增补，additive，Issue #359）**：`POST /api/v1/datasources/{id}/delete` 与
  `DELETE /api/v1/datasources/{id}` **完全等价**（同样的 `datasource:write` 校验、同一级联清理、同一响应与 404 语义），
  供**禁用了 `DELETE` 方法**的前置代理 / 网关环境使用；原 DELETE 路由保留，既有调用方不受影响。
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
- 不引入新依赖（§13；SQL 编辑器例外见 §15.3），不替换 UI 框架。
- **i18n 约定（2026-10-27 冻结）**：语言偏好的唯一持久化 key 为 `app.locale`（值 `zh-CN` /
  `en-US`），由 `stores/app` 负责读写并同步 `i18n.global.locale`；语言选项、单位等通用
  文案取 `common.*`（`common.ms` / `common.rows`），角色展示取 `users.role_*` /
  `roles.role_*`。
  **wire 值（角色 `admin|operator|viewer`、grant `kind`、`operation`/`tool` 的 target）
  不进翻译，只在展示层映射**；zh-CN 与 en-US 的 key 集合与顺序必须一致。
- 归属：fe-dev。

## 17. 审计日志保留 / 归档（B3，2026-10-15）

> 本节的代码已落盘（`platform-storage` + `platform-core` + `config/default.yaml`）；**服务端装配已接入（t18，2026-10-15）**，见 §17.4。

### 17.1 配置（`config/default.yaml` → `platform-core::AuditConfig`）

| 键 | 默认 | 语义 |
|---|---|---|
| `audit.enabled` | `true` | 关闭后清理任务不执行 |
| `audit.retention_days` | `0` | 保留天数；**`0` = 永久保留**（与 B3 之前行为一致），>0 时删除更早的记录 |
| `audit.cleanup_interval_secs` | `3600` | 清理周期（秒）；`0` = 关闭清理任务 |
| `audit.archive_dir` | `""` | 非空 = 删除前把过期记录导出 CSV 到该目录；空 = 只删不归档 |

- 保留期按 **UTC** 计算。
- **按租户覆盖（BE3，2026-10-17 冻结）**：settings 键 `audit.retention_days.<tenant_id>` 覆盖该租户保留期（`<tenant_id>` 词法同 §5.4 id，经 §5.1 白名单校验）；未覆盖的租户用全局 `audit.retention_days`。
- **读取优先级**：`audit.retention_days.<tenant_id>` → `audit.retention_days` → `0`（永久保留，与旧版一致）。
- 清理**触发条件**：`enabled && retention_days > 0 && cleanup_interval_secs > 0` 三者同时成立（per-tenant 覆盖同样受 `enabled` 门控；覆盖值 `0` = 该租户永久保留）。
- 无专门环境变量覆盖（§7 白名单不含 `audit.*`），仅由 `config/default.yaml` / 热重载配置提供。

### 17.2 归档 CSV 列序（**冻结**，勿重排——下游按列位读取）

`<archive_dir>/audit-archive-<UTC 时间戳>.csv`，每轮清理写一个文件，表头固定 10 列：

```
id, tenant_id, user_id, tool_name, datasource_id, result_rows, duration_ms, status, created_at, params
```

- `params` 为原始 JSON 文本，追加在最后一列。
- 该列序**不与** `platform-admin` 的审计导出共用实现（`platform-storage` 不得依赖 `platform-admin`），但列定义保持一致。

### 17.3 存储层接口（`platform-storage`）

```rust
// AuditRepo
pub async fn fetch_older_than(&self, cutoff: DateTime<Utc>, limit: i64) -> Result<Vec<AuditLog>, PlatformError>;
pub async fn fetch_older_than_for_tenant(&self, cutoff: DateTime<Utc>, limit: i64, tenant_id: &str) -> Result<Vec<AuditLog>, PlatformError>;
pub async fn delete_ids(&self, ids: &[i64]) -> Result<u64, PlatformError>;   // 空 ids 返回 0

// retention
pub fn retention_cutoff(now: DateTime<Utc>, retention_days: u64) -> DateTime<Utc>;   // now - days(UTC)，上限 36500 天
pub async fn purge_once(repo: &AuditRepo, audit: &AuditConfig) -> Result<PurgeReport, PlatformError>;                    // 全局批（排除有覆盖的租户）
pub async fn purge_tenant_once(repo: &AuditRepo, audit: &AuditConfig, tenant_id: &str) -> Result<PurgeReport, PlatformError>;  // 单租户批
```

- 循环语义：`fetch_older_than(cutoff, 1000)` → （`archive_dir` 非空时**先写归档**）→ `delete_ids`，直到取空；**写盘失败则不删该批**（避免归档丢失）。
- **按租户清理（BE3，2026-10-17 冻结）**：保留循环每 tick ① 经 `SettingsRepo` 取「存在 `audit.retention_days.<tenant>` 覆盖的租户集合」（新增前缀查询能力，如 `SettingsRepo::tenants_with_retention_override()`）；② 逐个覆盖租户按各自保留期跑 `purge_tenant_once`；③ 再跑一次全局 `purge_once`，其 `fetch_older_than` 内部 **排除有覆盖的租户**（`WHERE tenant_id NOT IN (...)`）——防止全局保留期误删被覆盖租户的更长保留数据。
- **顺序固定「先 per-tenant、后全局」**：两趟过滤互补；任一趟失败仅 `warn!` 不影响另一趟（best-effort 不变）。
- **并行用例互删问题（BE3 修复）**：per-tenant 过滤后不同租户的清理互不重叠，测试并行跑不同租户不再需要加锁。
- `purge_once` 返回 `PurgeReport { batches, deleted, archived_rows }`。
- 用 `fetch → delete` 取代「先查后删」的竞态。

### 17.4 服务端装配（**已装配，2026-10-15**）

- 约定：`platform-server` 在启动时 **`tokio::spawn(run_retention_loop(cfg, repo))`** 一次；循环**每 tick 从热重载配置重读** `audit.*`（改配置即时生效、无需重启）；best-effort（出错仅 `warn!`，不 panic、不阻塞）+ 随 graceful shutdown 退出。
- **当前状态（2026-10-15，t18）**：已在 `platform-server/src/main.rs:110` **无条件**装配一次 `tokio::spawn(run_retention_loop(hot.clone(), storage.audit()))`；是否真正清理由循环每 tick 自门控（`audit.enabled && retention_days > 0 && cleanup_interval_secs > 0`），缺省 `retention_days = 0` ⇒ 空转、不清理（与旧版一致）。`retention.rs` 模块注释已同步。本批已 `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` 验证通过。

### 17.5 CLI 手动 purge + 指标（**已实现，2026-10-15**）

- `platform-cli audit purge --older-than-days N [--archive-dir DIR] [--dry-run] [--tenant <id>]`：
  - `--older-than-days` **必填且必须 > 0**（`0` 会清空全部，直接报错拒参）；`--archive-dir` 非空时复用 `purge_once` 的「先归档后删」；`--dry-run` 走 `count_expired` **只数不删**、不触碰数据。
  - `--tenant <id>`（BE3，2026-10-17 冻结）：省略 = 全局（§17.3 语义，排除有覆盖的租户）；指定 = 只清理该租户（`purge_tenant_once`）。
  - 输出 JSON：dry-run → `{ dry_run, older_than_days, would_delete }`；实删 → `{ batches, deleted, archived_rows }`。
  - 与调度循环共用同一批存储原语（oldest-first、批量 1000），语义一致。
- 指标 `platform_audit_purged_total`（counter）：`purge_once` 每批删除后按删除行数累加（中途失败也如实计数），前缀 `platform_`。仅在装配了 recorder 的进程（`platform-server` 的 `/metrics`、由保留循环触发）可见；CLI 单跑无 exporter，只输出上述 JSON。
- **指标加租户维度（BE3，2026-10-17 冻结）**：`platform_audit_purged_total` 改为带 `tenant` label 的 counter（`IntCounterVec`）：per-tenant 清理记 `tenant="<id>"`，全局清理批记 `tenant="__global__"`（与限流 `__global__` 口径一致）。

---

## 18. M10 契约（2026-10-28 冻结，P0-1 / P0-2 / P0-3）

> 来源 `docs/dev-plan-v4.md §2.1 / §2.2 / §2.3`。**先冻结契约再动代码**（v4 §7.3）。本节只写「外部可见语义 + 跨 crate 边界」，实现细节留给各自 crate。

### 18.1 租户硬边界（P0-1）

**判定顺序（两层，缺一不可）**

1. **租户硬边界**：数据源所属租户 `handle.tenant_id` 必须等于调用者 `ctx.tenant_id`；
2. 通过后再走 §11 授权（`datasource` 层 + `tool` / `operation` 层）。

硬边界**在授权之前**，且**对所有角色生效（含 `admin`）**。管理面**默认**同样按租户隔离（各 handler 以 `ctx.tenant_id` 取数）；跨租户能力只有两处**显式登记**的例外——租户 CRUD（§5.4）与平台只读汇总（§29）；数据面**没有**例外：MCP 端口与 `/api/v1/mcp/*` 镜像都只服务调用者本租户。

**受影响面（全部必须走同一判定）**

| 面 | 无租户归属时的表现 |
|---|---|
| `tools/list` | 该数据源的工具**不出现**（不报错）；全局 `gateway_status` 是例外，零数据源时仍出现（§8.5） |
| `tools/call` | `DataSourceNotFound`（**404**，不用 `Forbidden`，避免成为 id 存在性探针） |
| `resources/list` / `templates/list` | 不出现 |
| `resources/read` | NotFound |
| `prompts/get`（带 `datasource_id` 参数） | NotFound |
| `GET /api/v1/mcp/tools` / `resources` / `prompts` | 同 MCP 侧（同一 catalog / tools 实例） |

**数据来源**

- `DataSourceHandle` 新增 `tenant_id: String`（`datasources.tenant_id` 早已存在，**不新增迁移**）；
- `DataSourceSpec` 新增 `tenant_id: String`（`spec_from_record` 从记录填充；`DataSourceSpec::new` 显式传参）；
- `fingerprint` **纳入** `tenant_id`（跨租户同名 id 不允许复用池）。

**`allows_datasource` 语义收敛**

- `TenantContext::allows_datasource` 的**空数组 = 本租户全部数据源**（不再是「全平台全部」）；
- `admin` 的短路只保留在 §11 授权层（`GrantStore`），不再隐含跨租户。

**验收（DoD）**

- 双租户真 PG 用例：租户 B 的 `tools/list` 不含 A 的 `ds_*`；B 直呼 A 的工具 → 404；`resources/read db://a/tables` → NotFound；
- **反向用例**：把硬边界判定注释掉后上述用例必须变红；
- 既有单租户用例（含 e2e 快照）不回归。

### 18.2 Agent 独立身份：API Key（P0-2）

**密钥格式（冻结）**

- 明文：`pk_` + 32 位小写 hex（沿用 `ApiKeyRepo::create` 现有生成器）；仅创建响应出现一次，**不落库、不落日志、不回显**；
- 存储：`api_keys.key_hash` = SHA-256 hex（`platform_storage::hash_api_key` 仍是唯一实现）。

**MCP 传输（冻结）：`Authorization: Bearer pk_...`**

- MCP 端口（3001）改用**复合 AuthProvider**：token 以 `pk_` 开头 → API Key 校验；否则按 JWT 校验；
- `X-API-Key` 头继续由 `ApiKeyAuth` 中间件支持（REST/兼容路径），两者语义一致；
- **吊销即时生效**：每请求查库校验，不加 TTL 缓存；
- 校验失败 / 吊销 / 禁用一律 401，响应不区分原因。

**管理端点（新增，均在 `/api/v1` 下，权限 `settings:manage`）**

| 方法 | 路径 | 请求 | 响应 |
|---|---|---|---|
| GET | `/api-keys` | — | 本租户 key 列表（不含 hash/明文），按 `created_at` 倒序 |
| POST | `/api-keys` | `{name, role?, datasource_ids?, expires_at?}` | `201`：`{key: ApiKeyView, raw_key}`（**明文仅此一次**） |
| PATCH | `/api-keys/{id}` | `{name?, role?, datasource_ids?, expires_at?}` | `200`：`ApiKeyView`；不改 `key_hash`（§38.2） |
| POST | `/api-keys/{id}/rotate` | — | `200`：`{key: ApiKeyView, raw_key}`；旧令牌立即失效（§38.2） |
| DELETE | `/api-keys/{id}` | — | `204`；不存在或跨租户 → `404` |

- `ApiKeyView` 字段：`id, name, role, datasource_ids, enabled, created_at, last_used_at, revoked_at, expires_at`；`expires_at = null` 表示永不过期（2026-11-06 补充，见 §38）；
- `role` 缺省 `viewer`；**不得超过调用者角色**（admin > operator > viewer），否则 `403`；
- `datasource_ids` 缺省空数组（= 本租户全部，§18.1 语义）；**必须全部属于本租户**，否则 `400`；
- `name` 必填、trim 后非空、≤ 64 字符；同租户内允许重名；
- 所有列表/撤销按 `ctx.tenant_id` 过滤（跨租户不可见）。

**CLI（无 UI 场景）**

- `platform-cli api-key issue --tenant <id> --name <n> [--role <r>] [--datasource <id>]...`：打印 `{id, raw_key}`（stdout 一次性输出，不写日志）；
- `platform-cli api-key revoke --tenant <id> --id <id>`；`platform-cli api-key list --tenant <id>`。

**前端**

- `/api-keys` 页：列表（名称/角色/数据源数/状态/创建时间/最后使用）+ 新建（角色、数据源多选）+ 吊销（二次确认）；
- 新建成功后**只此一次**展示明文，提供复制；关闭后不可再取；
- i18n key 中英齐备（§16.3 基线）。

**验收（DoD）**

- 用新签 key 直连 MCP 3001 `tools/list` 成功；吊销后同 key 立即 401；
- key 的 `tenant_id` 生效：跨租户数据源仍被 §18.1 拦住（404）；
- 明文不出现在库、日志、后续 GET 响应中；
- 权限矩阵：`viewer` 调 `POST /api-keys` → 403；
- 反向用例：去掉 role 上限校验后「operator 签发 admin key」用例必须变红。


### 18.3 外部 MCP 联邦接线（P0-3，2026-10-28 冻结）

> 来源 `docs/dev-plan-v4.md §2.3`。**现状（2026-10-28 核实）**：`FederationBackend` 全仓只在两处被实例化——`backend/crates/platform-gateway/src/federation.rs:251`（单测）与 `backend/crates/platform-gateway/tests/federation.rs:93`；`backend/crates/platform-server/src/main.rs:210` 只把数据源 backend 装进 `McpRouter`。因此 `/api/v1/mcp/external` 登记的目标**永远不会**出现在 `tools/list`，`auth_ref` 落库后无人消费——联邦整体是死代码。本节冻结接线后的对外语义；实现细节留在各自 crate。

**冻结范围**：工具命名、目标名唯一性、数据面隔离、刷新时机、失败降级、`auth_ref` 出站鉴权、预算、错误码、装配边界。
**不含**：stdio 传输（本期显式 400）、跨源联邦 JOIN、前端 `/mcp-external` 页面（已存在，见 `docs/progress.md §7` #2）。

**工具命名（冻结）**

- 远端工具以 **`<target>_<tool>`** 暴露；`<target>` = `external_mcp_targets.name`（**不是** `id`），`<tool>` = 远端原始工具名，**原样透传、不改写、不二次校验**。
- 实现沿用 `qualify_tool_name`（`platform-gateway/src/router.rs:85`）与 `resolve_tool_name`（同文件 `:94`：最长前缀 + `_` 边界匹配）。
- 数据源工具同样是 `<datasource_id>_<tool>`，因此 target 名与 `datasources.id` **共处一个命名空间**。`name` 的唯一性是**路由正确性**前提，不是命名美观问题：`McpRouter::targets()` 是各 backend `targets()` 的并集（`router.rs:232`），`dispatch` 只按 target 字符串找到**第一个**匹配的 backend（`router.rs:333`）——两个租户各有一个同名 target 时，字符串层面无法区分租户，必然串租户路由。

**目标名约束（冻结）**

- 正则 **`^[a-z0-9][a-z0-9_-]{0,63}$`**（长度 1–64，首字符必须是小写字母或数字，其后允许小写字母、数字、`_`、`-`）。不满足 → **400**。
- **全平台唯一（非按租户唯一）**：数据库层面 `UNIQUE (name)`。
- **不得与任何租户的任何 `datasources.id` 重名**；冲突 → **409**。
- **需新增迁移（实现方必做）**：现有 `backend/crates/platform-storage/migrations/004_external_mcp.sql` 只建了 `CREATE INDEX idx_external_targets_tenant ON external_mcp_targets(tenant_id)`，**没有 `name` 唯一约束**。必须新增迁移（当前最大编号为 `008_daily_quota.sql`，即 `009_*.sql`）添加 `CREATE UNIQUE INDEX … ON external_mcp_targets(name)`。应用层预检只需用于给出友好的 409 文案，**不得替代**索引：并发创建（同租户内或跨租户）只能由数据库保证，否则会出现两条同名目标、进而串租户。
- 存量数据：迁移若发现重名必须**失败并保留数据**（迁移前 `SELECT name … GROUP BY name HAVING count(*) > 1` 主动抛错），**禁止**自动改名或删除；由运维人工处理后再迁移。
- 数据源侧**不新增**约束（越界）：若某租户后来创建了 id 等于既有 target 名的数据源，由刷新时把该 target 判为 `invalid` 并跳过（见下「失败降级」），不阻断数据源创建。

**数据面隔离（冻结，与 §18.1 同口径）**

- `tools/list`：**只**返回 `tenant_id == ctx.tenant_id` 的已缓存目标的工具；**`admin` 亦不例外**。
- `tools/call` 跨租户 → **404 `ToolNotFound`**（**不是 403**），且**必须在建连之前**返回：不得发出站请求，也不得因远端可达性不同而产生状态码/时延差异（否则成为存在性 + 可达性探针）。现状 `federation.rs` 返回 `GatewayError::Forbidden`（403）与 `|| ctx.role == Role::Admin` 短路**必须删除**。
- 目标已从缓存移除（降级 / 删除 / 禁用）但仍被调用 → 同样 **404**。
- 缓存装载：`list_enabled()` 取**全平台**启用目标（`platform-storage/src/external_target.rs:167`，`WHERE enabled`，无租户条件），租户裁剪**只**发生在 `list_tools` / `call` 的请求路径上（装配时调用者租户未知，禁止预过滤）。
- 管理面 `GET /api/v1/mcp/external` 维持现状：按 `ctx.tenant_id` 过滤（`platform-admin/src/handlers/mcp.rs:70` 的 `list_by_tenant`），`DELETE` 跨租户 → 404（现状已如此）。P0-3 **不**新增跨租户列表能力；若将来要给 admin 一个「全平台目标」视图，属新增契约（且需审计），不在本节。

**刷新时机（冻结）**

1. **启动一次**：DB 初始化与数据源 registry 就绪后调用 `FederationBackend::refresh()`；**失败只 `warn!`**，不阻塞启动、不退出进程（与数据源池 reconcile 的 best-effort 一致）。
2. **写后同步刷新**：`POST /api/v1/mcp/external` 与 `DELETE /api/v1/mcp/external/{id}` **写入成功并提交后同步 await 一次刷新**，使「新增 / 删除在响应返回时即生效」可被用例断言；刷新失败**不得**把已成功的写入改成 5xx（数据已落库，只 `warn!` + 指标，由 30s 对账兜底）。
3. **每 30s 对账**：与数据源池 reconcile 同节奏、**固定间隔**（§14.1 #16），每 tick 重新 `list_enabled()` 并重建缓存。
- **不变量：缓存替换必须原子**。现状 `refresh_from` 是 `cache.clear()` 后逐条 `insert`，中间有可见空窗——30s 对账会让 `tools/list` 周期性丢失全部联邦工具。实现须「先构建完整新快照再整体替换」（`ArcSwap` / 换 `Arc<DashMap>` / 先写临时结构再 swap），**禁止**原地 clear。
- 刷新之间的 `tools/list` 只读缓存，**不在请求路径上建连远端**（`ToolBackend::list_tools` 必须保持同步）。

**失败降级（冻结）**

- 触发条件（任一）：连接/TLS 失败或超过连接超时、`tools/list` 超时或报错、`auth_ref` 解析失败、`name` 非法或与 `datasources.id` 冲突、`transport = stdio`（本期不支持）。
- 后果：该目标**从缓存移除**（其工具不出现在 `tools/list`，调用 404）+ `warn!`（含 target 名与错误类别，**不含 secret**）+ `platform_federation_refresh_total{outcome}` 自增；**不影响**其它目标，也**不影响**本地数据源工具（联邦是独立 `ToolBackend`，任一目标失败不得让 `dispatch` 对本地工具返回错误）。
- 凭据解析失败**不得**降级为「不带鉴权重试」：宁可不暴露，也不把请求打到可能是公开或不匹配的端点。
- `outcome` 取值（**冻结**，snake_case）：`ok` / `unreachable` / `timeout` / `auth_failed` / `invalid` / `removed`。指标名 `platform_federation_refresh_total`（counter，`platform_` 前缀，与 `platform_datasource_pool_reload_total` 同族）；`outcome` label 必含，允许额外 `target` label。
- `GET /api/v1/mcp/external` 是**登记表**视图：降级不改变它的返回（管理面仍看到已登记目标），只有 `tools/list` / `tools/call` 受影响。

**`auth_ref` 出站鉴权（冻结）**

- 形状 = `CredentialRef`（`platform-datasource/src/credential.rs:16`）的 JSON：
  `{"type":"env","var":…}` / `{"type":"vault","path":…,"key":…}` / `{"type":"k8s","namespace":…,"name":…,"key":…}` / `{"type":"inline","value":…}`。
- `encrypted` 变体**不接受**（其 AAD 是数据源 id，外部目标没有对应的加密写入路径）→ **400**；未知 `type` → **400**（复用 `validate_credential_ref` 的既有文案口径，`platform-admin/src/dto.rs:349`）。
- `inline` 受 **`PLATFORM_ALLOW_INLINE_CREDENTIALS`** 控制（缺省 false，关闭时 → **400**），复用同一开关与同一校验函数，**不新增**第二套开关。
- 解析：**每次建连前**经 `CredentialResolver`（`platform-server` 已装配的 `CompositeResolver` 实例）解析 `auth_ref`；`resolve_for` 的 `datasource_id` 参数传 target 的 `id`（对 env/vault/k8s 无影响）。
- 出站头：**`Authorization: Bearer <secret>`**。`auth_ref` 为 `null`/缺省 ⇒ **不带**该头（明确允许，与「解析失败」区分）。
- **明文不落库、不回显、不进日志**：生产路径（env/vault/k8s）只存**引用**；`inline` 仅用于 `PLATFORM_ALLOW_INLINE_CREDENTIALS=true` 的本地测试（此时明文随 `auth_ref` 落库，属已知例外）。`GET`/`POST` 响应中的 `auth_ref` 若含 `inline`，`value` **必须替换为 `"***"`**；`warn!`/`info!` 只允许出现 target 名与错误类别。

**预算（冻结）**

| 项 | 值 / 行为 |
|---|---|
| 连接（含 TLS 握手）超时 | **5s**，固定常量（不读配置） |
| `tools/list` 超时 | `mcp.query_timeout_secs`（缺省 15，`platform-core/src/config.rs:109`） |
| `tools/call` 超时 | 同上 |
| 结果上限 | 序列化后字节数 > `mcp.max_result_bytes`（缺省 5 MiB）⇒ **报错，不返回截断结果**（沿用本地工具同类错误的既有映射，本节不新增错误变体） |
| QPS / 每日配额 / 审计 | 仍由 **`ToolGovernor`** 统一执行，与本地工具**同一路径**（`McpRouter::dispatch`，`router.rs:342`） |
| 重试 | **不自动重试**（远端工具可能非幂等，重试会重复副作用）；一次 `tools/call` 只发一次远端请求 |
| 连接生命周期 | 按 target 复用长连接（替代现状每次 `connect → shut_down`）；**一次失败即丢弃该 target 的连接**，下次调用重连 |
| 策略维度 | `tool_policies(tenant_id, datasource_id, tool_name)` 复用：联邦以 **target 名**填 `datasource_id`、裸远端工具名填 `tool_name`；`GET/PUT /api/v1/mcp/tools/{name}/policy` 的 `{name}` 仍是限定名 `<target>_<tool>`，按 target 最长前缀拆分（§10.1 同口径） |

**错误码（冻结）**

| 场景 | 状态码 | 说明 |
|---|---|---|
| `POST` 且 `transport = stdio` | **400** | 本期未支持；现状是 refresh 时 `warn` 跳过，改为入口即拒 |
| `auth_ref` 形状非法 / `encrypted` / `inline` 未开启 | **400** | 见上 |
| `name` 不满足正则；`url` 非 `http`/`https` | **400** | 入口校验 |
| `name` 已存在（任意租户）或与任意 `datasources.id` 相同 | **409** | 唯一约束冲突；并发场景同样 409（数据库返回唯一冲突） |
| `tools/call` 跨租户 / 目标不存在 / 已降级移除 | **404** | `ToolNotFound`，**不用 403**（避免存在性探针，与 §18.1 一致） |
| `DELETE /api/v1/mcp/external/{id}` 跨租户或不存在 | **404** | 现状保持 |
| 远端超时 / 不可达 / 远端返回错误 | **5xx** | 沿用既有 `PlatformError` 映射；本节**不新增** 4xx 码、不新增错误变体 |

**装配边界（跨 crate）**

- `platform-server/src/main.rs`：在 `McpRouter::with_backend(registry.ids(), backend)`（`main.rs:210`）之后 `add_backend(Arc::new(federation))`；`governor` 与 `grants` 已挂在 router 上，联邦**自动共享**——**不要**为联邦再装一份 governor（否则 QPS/配额/审计对联邦工具双计或漏计）。
- `platform-gateway`：`FederationBackend::new(repo)` **签名不变**（`federation.rs:251` 与 `tests/federation.rs:93` 依赖），新增 `with_resolver(…) / with_limits(…) / with_metrics(…)` 构造器；`ToolBackend` trait 签名（`router.rs:132` / `:136`）**不变**。
- `platform-storage`：新增 `009_*.sql`（name 唯一索引）；查询侧补「name 是否已存在」「是否与 `datasources.id` 冲突」两个检查方法。
- `platform-admin`：`ExternalTargetRequest`（`dto.rs:556`）加 `name` 正则、`url` scheme、`auth_ref` 三项校验（`auth_ref` 复用 `validate_credential_ref(state.allow_inline_credentials)`）。
- 文件归属按 §14 / §14.2：`migrations/**` 归 storage owner，`platform-gateway/src/federation.rs` 归 gateway owner，`platform-server/src/main.rs` 归 server owner，`backend/crates/*/tests/**` 归测试 owner——**一文件一写者**，串行派发。

**兼容性说明（§7.3）**

- 本节为**纯新增**小节，不改 §18.1 / §18.2 的既有语义，不新增 HTTP 错误变体。
- **唯一收紧点（有意为之）**：`admin` 不再能通过联邦看到或调用其它租户的外部工具（现状 `federation.rs` 的 `|| role == Admin` 与 403 必须删除）。影响面仅限「跨租户联邦工具」——该能力此前从未装配（死代码），**无存量调用方**。
- 第二处收紧：`name` 新增正则与全平台唯一约束（此前无任何约束）。存量重名由迁移**显式失败**而非静默修复。
- `tools/list` 增量：装配后本租户已登记目标的工具会**真实出现**（此前永不出现）。若有前端快照 / e2e 断言「联邦工具不出现」，需同批更新。
- 新增指标与新增迁移属增量，不影响既有 `/metrics` 消费者与既有 001–008 迁移路径。

**验收（DoD）**

- 单目标闭环（本地 echo MCP，复用 `platform-gateway/tests/federation.rs` 的 rmcp 上游 harness）：`POST /api/v1/mcp/external` 后 `tools/list` 出现 `<target>_echo` 且 `tools/call` 成功；`DELETE` 后**在响应返回时**同一查询即消失。
- 双租户真 PG：A 的 target 不出现在 B 的 `tools/list`；B 直呼 `<A_target>_echo` → **404**，且用一个**不可达** URL 断言返回仍是 404（不是 5xx），证明未建连。
- **反向用例 1（隔离）**：把 `list_tools` 的租户判定改回 `|| ctx.role == Role::Admin`、把 `call` 的 404 改回 `Forbidden` 后，上述用例**必须变红**。
- **反向用例 2（唯一性）**：去掉 `name` 唯一索引（仅保留应用层预检）后，两个租户**并发**创建同名 target 的用例**必须变红**（期望恰好一条 201/200、一条 409）。
- 降级：把某 target 指向不可达端口 → 其工具不在 `tools/list`，本地 `ds_*` 工具仍在且可调用；`platform_federation_refresh_total{outcome="unreachable"}` 增加。
- `auth_ref`：`env` 指向未设置的变量 → 该 target 降级 + `outcome="auth_failed"`；`inline` 且开关关闭 → `POST` 400；`GET` 响应中 `inline.value == "***"`；日志中无 secret。
- 预算：远端 sleep 超过 `mcp.query_timeout_secs` → 调用失败且远端**只收到 1 次**请求（echo server 计数断言，证明不重试）；结果大于 `mcp.max_result_bytes` → 报错且不返回截断内容。
- 回归：未登记任何目标时 `tools/list` 与现状一致；本地数据源工具在联邦刷新失败期间照常可用。

---

## 19. M11 第二批契约（2026-10-28 冻结：B2 / C2 / A4 / D2）

> 依据 `docs/dev-plan-v4.md` §3（治理纵深）与 §7（DoD）。本节为**冻结**段落：实现方按此形状动码，**不得自创字段名 / 错误码 / 环境变量**；发现缺口回报 docs owner，不得边写边改契约。
> 排序：B2 与 B3 触同一批文件（adapter + guard），仍**串行**；C3 与 C2 同触 `platform-server/src/main.rs`，**串行**（C2 先，C3 下一波）。

### 19.1 B2 结果集治理：读取期截断（`platform-datasource`）

**现状（2026-10-28 核对）**：三方言 `execute_query` 一律 `fetch_all` 全量物化，`max_rows` / `max_bytes` 只在 `platform-mcp-server` 拿回整份结果后裁剪（`tools.rs::enforce_byte_limit` 与 `truncate`）。超大结果先吃满内存再丢弃。

**冻结语义**

1. 三方言的取数路径（`PgAdapter/MySqlAdapter/SqliteAdapter` 的 `fetch`）由 `fetch_all` 改为**流式读取**（`sqlx::query(...).fetch(...)`）：收集到第 `max_rows` 行后，若流里**还有下一行**，即标 `truncated = true` 并停止拉取（不把剩余行读进内存）；字节上限同理。**不注入 / 不改写调用方 SQL**（不自动追加 `LIMIT`）。
2. 结果形状保持既有字段不变（§15.1）：`{columns, rows, row_count, truncated, duration_ms}`；§19.1.1 增补的可选 `next_cursor` 是唯一例外。`row_count` = 实际返回行数。`truncated = true` **当且仅当**「流里还有数据但被上限截住」；整份结果本就不超限时为 `false`（沿用既有 `truncated = rows.len() > limit` 的对外语义，只是判定从「取全后比长度」改为「多取一行即停」）。
3. 上限来源 = 策略合成后的 `max_rows` / `max_bytes`（§10 生效顺序：策略 > 全局默认），**由调用方传入**；adapter 不读配置、不读策略、不查库。
4. 签名扩展（§8.1 兼容性变更，**只此一处**）：`DatabaseAdapter::execute_readonly(&self, sql: &str, limits: QueryLimits)`（原第二参 `limit: usize` 由 `limits` 取代）；`QueryLimits { max_rows: usize, max_bytes: usize }` 的 `Default` = `1000` / `5 MiB`（= `mcp.max_result_rows` / `max_result_bytes` 的默认值）。既有调用点必须显式传值，**不得**留 `usize::MAX`「无上限」直通。`HARD_FETCH_CAP`（10000）保留为**硬上限兜底**：`max_rows` 取 `min(limits.max_rows, HARD_FETCH_CAP)`。
5. 字节口径与 `enforce_byte_limit` 一致（**行数组**的 JSON 序列化长度，不含外层对象）。单行本身超上限时**允许**返回该行并标 `truncated = true`（至少一行可观测），但**不得**继续读第二行。
6. `platform-mcp-server` 的 `enforce_byte_limit` **保留**为二次保险（防御上限被绕过），不重复计数。
7. 不变：MySQL 派生表包裹与失败重跑逻辑（B3 处理）；`sample_data` / `list_tables` 等其余工具的行数上限沿用各自实现。
8. 可观测：新增 `platform_query_rows_dropped_total{db_type}`（counter），每次因上限停读 `+1`；前缀 `platform_`（§6）。

**兼容性**：对调用方表现为「同样的 `truncated` 语义、更早停读」，无 HTTP/DTO 变化，`QueryResult` 无新增必填字段。策略里 `max_rows = 0` 的旧数据按默认值处理（§10.1 已规定 PUT 拒绝 0）。

#### 19.1.1 截断续取、预算与截断元数据（2026-11-06 增补，additive）

1. `execute_query` 入参新增**可选** `cursor`（string）与 `max_bytes`（integer）；不传即首次调用、使用当前策略上限。其它工具不接受 `cursor`。
2. 出参在既有 `{columns, rows, row_count, truncated, duration_ms}` 上新增：
   - `next_cursor`（string|null）：`truncated = true` 时**总是出现**（无游标为 `null`）；
   - `truncation_reason`（`row_limit` / `byte_budget`）：`truncated = true` 时出现，按**先触发的上限**取值；
   - `no_cursor_reason`（string|null）：`truncated = true && next_cursor = null` 时给出，取值 `statement_not_paginable` / `byte_budget_zero_rows` / `cursor_disabled`；
   - `largest_row_bytes`（integer|null）：`truncation_reason = byte_budget` 时尽量给出本次尝试的最大单行序列化字节数，无法计算为 `null`；
   - `response_bytes`（integer）：本次结果 JSON 的序列化字节数，**不含 `response_bytes` 字段自身**；
   - `effective_max_bytes`（integer）：本次实际生效的字节上限（请求值或策略上限）。
3. **`max_bytes` 语义**：请求值必须在 `[1024, 策略上限]` 内；`>` 策略上限 → `BadRequest`，消息以 `max_bytes_exceeds_limit` 开头且带 `requested` / `limit` / `effective_max_bytes`；`<` 1024 → `BadRequest`；不传 → 策略上限。**不静默 clamp**。工具 schema 同时声明 `minimum: 1024`，因此是**双层校验**：客户端先拦、服务端兜底，两者语义一致；客户端未校验时服务端仍返回 `max_bytes must be at least 1024`。
4. 续取必须回传**原始 `sql`** 与 `cursor`；`limit` / `max_bytes` 仍按**本次**调用生效（页大小可变）。服务端以
   `SELECT * FROM (<原始 sql>) AS _cursor_page` 重新执行，并按方言补分页后缀：
   PG `OFFSET n`、MySQL `LIMIT 18446744073709551615 OFFSET n`、SQLite `LIMIT -1 OFFSET n`。
5. 游标是不透明字符串（hex(JSON)），只含 `(version, datasource_id, sha256(sql), offset, expires_at)`；有效期 **600s**，从签发时刻绝对过期，不滑动、不续期。
   **无服务端状态、无新表 / 迁移**：多副本与数据面主备切换后仍可用；续取仍走 §18.1 的数据源归属校验。
   **游标不是鉴权凭证**：篡改只影响分页位置，不能绕过租户 / 数据源 / 工具授权。
6. 失败语义（沿用 `BadRequest`，HTTP 400，**不新增错误码**）：非法格式 `invalid cursor`；过期 `cursor expired; rerun the query`；
   查询不一致 `cursor does not match the query; resend the original request`（`execute_query` 与 `search_schema_page` 共用同一文案，不再出现 `sql`）；数据源不一致 `cursor does not belong to this datasource`；
   语句不可分页 `cursor cannot be applied to this statement`；预算越界 `max_bytes_exceeds_limit`。
7. **结果稳定性**：续取依赖原 SQL 的确定性排序。无 `ORDER BY`、或两次调用之间数据变化时，可能重复 / 漏行；平台**不做结果快照**。
   同一 `cursor` + 同一 `sql` 可以重试，但每次重新执行查询、消耗数据库资源；数据变化时结果不保证幂等。
   `OFFSET` 越深代价越高，本能力面向人工排障，**不面向一致性报告或大批量导出**。
8. **兼容性**：不传 `cursor` 时，除上述新增字段外，其余字段与行为不变；`next_cursor` / `truncation_reason` 仅在截断时出现，旧客户端忽略即可。无 DTO 必填字段、无迁移。

#### 19.1.2 结果值类型映射（2026-12-01 增补，缺陷修复，additive）

三方言 `execute_query` / `sample_data` / 写工具结果集的行值按以下映射转 JSON：

| 数据库类型 | JSON 值 |
|---|---|
| 整数（`int2/4/8` 等） | number |
| 浮点（`float4/8`） | number |
| 精确十进制（PG `numeric`、MySQL `DECIMAL`/`NUMERIC`） | **十进制字符串**，去掉多余的尾零（`normalized`，如 `"399.5"`），避免 f64 精度损失；跨方言一致 |
| 布尔 | boolean |
| 文本 / UUID / 日期时间 | string（UUID 为规范文本；时间戳为 RFC 3339 或数据库原生文本） |
| SQL NULL | null |

**兼容性**：此前 PG `numeric` / MySQL `DECIMAL` 未命中解码分支而返回 `null`，属缺陷；修复后返回十进制字符串。字段、返回形状与其它类型映射不变。

### 19.2 C2 迁移回滚守卫 + `db status`

**现状**：`Storage::pending_migrations()` 只算「库落后于二进制」；库**比二进制新**（回滚部署）时返回空 → 静默启动，写不存在的列才报错（`progress §7` #11 所述 v4 §1 #8）。

**冻结语义**

1. `Storage::unexpected_applied() -> Result<Vec<i64>, PlatformError>`：`_sqlx_migrations WHERE success` 中**不在本二进制 embedded 集合**的版本，升序。无 `_sqlx_migrations` 表（42P01）⇒ 空，与 `pending_migrations` 一致。
2. 启动顺序（`platform-server`）：**先** `unexpected_applied()`，非空 ⇒ 拒绝启动，消息形如
   `database schema is ahead of this build: 3 migration(s) not in this binary: [10, 11, 12]; deploy a newer build or restore a backup`；
   **再**走既有 `PLATFORM_SKIP_MIGRATE` 分支（pending 判定）。两个分支都执行该检查。
3. 逃生开关 `PLATFORM_ALLOW_SCHEMA_AHEAD=1`（缺省关闭，见 §7）：置位 ⇒ 只 `warn!` 并继续；其它取值视为未设置。
4. CLI `platform-cli db status [--json]`：
   - `--json`：`{"pending":[..],"unexpected":[..],"embedded_latest":<i64>,"applied_latest":<i64|null>}`（`applied_latest` = 库中最大成功版本，空库为 `null`）。
   - 人类可读：逐行 `pending: 10, 11` / `unexpected: -` / `embedded_latest: 12` / `applied_latest: 9`。
   - 退出码：无问题 **0**；有 pending 或 unexpected **2**；连接/查询失败 **1**（错误进 stderr）。**只读**：不迁移、不写库。
5. `pending_migrations()` 语义与门槛**不变**（§7 与 Helm 迁移 Job 依赖）。

### 19.3 A4 入口硬化 bundle

**(a) 弱密钥拒绝（`AppConfig::validate()`）**

- `auth.jwt_secret.trim()` 满足任一 ⇒ `Config` 错误、启动失败：长度 **< 16**；或（大小写不敏感、去首尾空白）命中占位集合 `change-me` / `changeme` / `change_me` / `secret` / `password` / `dev-secret` / `test-secret` / `xxx`。
- 错误消息**不得回显密钥内容**，只报规则（如 `auth.jwt_secret must be at least 16 characters and must not be a placeholder`）。
- 同批必须改掉的夹具：`config.rs` / `hot_reload.rs` 单测中的短 secret；`.env.example`（改为空值 + 注释 `openssl rand -hex 32`）；`README.md` / `docs/local-dev.md` 示例。`.cnb.yml` 的 `ci-only-not-a-real-secret` / `e2e-only-not-a-real-secret`（≥16 且非占位）**不改**。
- 兼容性（**有意的破坏性收紧**）：升级时若仍用占位密钥会直接起不来（fail-fast 优于带弱密钥对外服务）。`.env.example` 的 `change-me` 由「能跑」变「起不来」，README 首跑命令本来就要求替换。

**(b) 受信代理下的登录限速键（§4.1 补充）**

- 新增 `PLATFORM_TRUST_PROXY=1`（缺省关闭，见 §7）。
- 开启 ⇒ 限速键的 IP 取 `X-Forwarded-For` **最左**一个可 `IpAddr` 解析的段；头缺失 / 全非法 ⇒ 回退 `ConnectInfo` 对端地址。关闭 ⇒ 恒用对端地址（现状）。
- 键仍是 `(client IP, username)`，窗口阈值与 429 语义、401 统一失败语义**均不变**。

**(c) 响应安全头（`deploy/nginx.allinone.conf` 与 `frontend/nginx.conf`）**

- 恒发：`X-Content-Type-Options: nosniff`、`X-Frame-Options: DENY`、`Referrer-Policy: no-referrer`、`Permissions-Policy: geolocation=(), microphone=(), camera=()`。
- `Content-Security-Policy`：`default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; font-src 'self' data:; frame-ancestors 'none'; base-uri 'self'`（Vite 产物 + antd 内联样式，故保留 `style-src 'unsafe-inline'`；**禁止** `unsafe-eval`）。
- `Strict-Transport-Security` **默认不发**（容器内是 http，误发会被浏览器缓存），TLS 终止方自行添加；本节不提供开关。
- 兼容性：只增响应头；`/mcp` 的 SSE 长连接不受影响（头加在 `server` 块，不影响 `proxy_buffering off`）。

### 19.4 D2 审计可读性

**冻结语义**

1. 迁移 `011_audit_error_reason.sql`：`ALTER TABLE audit_logs ADD COLUMN IF NOT EXISTS error_reason TEXT NULL;`（只增列，不回填、不改索引）。
   **编号订正（2026-10-28，D2 实现时）**：本节冻结时写的 `010` 已被 §20 的 `010_privileged_write.sql` 占用，实际落盘为 `011`；文件内容与语义均未变，仅编号顺延。
2. 写入：`status` ∈ {`error`, `denied`, `rejected`} 时允许带失败原因（纯文本，**截断到 512 字符且落在 char 边界**）；`ok` 恒 `NULL`。原因文本沿用 §10 的脱敏口径，**不得**包含凭证。
3. `GET /api/v1/audit/logs` 的 `items[*]` 新增：
   - `username: string | null`：`user_id` 在**本租户** `users` 表对应的 `username`；查不到（历史行 / 已删用户 / `user_id` 为空）⇒ `null`。
   - `error_reason: string | null`。
   - 其余字段与 `{items,total,page,page_size}` 形状不变（§2）。
4. 新增筛选 `datasource_id`（精确匹配，可选）；`tool` / `status` / `from` / `to` / `sort_by` 白名单与默认顺序**不变**（§2.1）。CSV 导出与 §17.2 归档列序**冻结不动**（新增列不进 CSV）。
5. 前端 `/audit`：新增「用户」列（`username` 优先，否则 `—` 且 `title` 显示 `user_id`）、失败原因（`error_reason`，hover 显示全文）、数据源筛选（下拉取 `GET /api/v1/datasources`）；i18n `zh-CN` / `en-US` 同步。
6. 性能：username **批量**解析（一次 `WHERE id = ANY($1)` 或 SQL `LEFT JOIN users`），禁止逐行查询；`user_id` 非 UUID 文本时不得报错（按查不到处理）。
7. 兼容性：纯增量字段；老前端忽略新字段；`tool_policies` 与审计归档不受影响。

**反向用例（本节四块都必须有「去掉改动就变红」）**

- B2：停读判定改回恒 `false`（全量 `fetch_all`）后，`rows_exceeding_max_rows_stop_reading` 变红。
- C2：`unexpected_applied()` 改成恒返空后，`schema_ahead_refuses_to_start` 变红。
- A4：去掉占位符检查后 `rejects_placeholder_jwt_secret` 变红；去掉 `TRUST_PROXY` 分支后 `login_rate_limit_uses_leftmost_forwarded_ip` 变红。
- D2：去掉 `error_reason` 写入后 `failed_call_records_reason` 变红；去掉 username 解析后 `audit_rows_expose_username` 变红。



---

## 20. M12 特权写操作契约（2026-10-28 冻结：`execute_statement`）

> 状态：**已冻结（2026-10-28）**；P1 实现见后续 PR（见 `progress.md §7 #20`）。
> 依据：产品决策「能力全量 / 新权限点 `db:write` / 新增独立工具」，并确认：① 权限 wire 名取 `db:write`；② P1 拒绝事务控制（`BEGIN/COMMIT/ROLLBACK/SAVEPOINT` 一律 400），会话事务留 P2；③ 主机能力 denylist **不可配置**。
> **风险等级最高**：该工具绕过本平台的只读保证。默认全关，四重门（全局开关 → 数据源开关 → 权限点 → 显式策略）+ 语句分类 + 主机能力 denylist + 逐语句审计。

### 20.1 命名、暴露与四重门

1. 新 base tool `execute_statement`，对 Agent 暴露为 `<datasource_id>_execute_statement`。`BASE_TOOLS` 的原有只读工具**不变**，只读语义不变。
2. 以下**全部满足**才进 `tools/list` 且可调：
   - 全局 `mcp.privileged_write_enabled = true`（`config/default.yaml` + `AppConfig`，缺省 `false`；可用 `PLATFORM_MCP_PRIVILEGED_WRITE_ENABLED` 覆盖，见 §7）；
   - 数据源 `write_enabled = true`（新列，缺省 `false`，§20.2）；
   - 调用者具备 `db:write`（§20.3）；
   - 该工具**显式配置了策略且 `enabled = true`**。这是对 §10「未配置策略行为不变」的**唯一例外**：写工具未配置策略 ⇒ 视为 `disabled`。
3. 任一条不满足：工具不出现在 `tools/list`；直接调用返回 **404**（`ToolNotFound`，不做存在性探针），与「策略禁用」一致。
4. 租户硬边界（§18.1）不变：跨租户一律 404，admin 亦然。
5. 管理面 `GET /api/v1/mcp/tools` 同样按上述条件过滤（与 MCP 端口同源判定，禁止两处漂移）。

### 20.2 数据源侧（存储 + 连接池）

1. 迁移：`datasources` 增列 `write_enabled BOOLEAN NOT NULL DEFAULT false`。本次实际取号 `010_privileged_write.sql`；§19.4 D2 的审计原因列随后取 `011_audit_error_reason.sql`。**先落地者取号，禁止重编号已应用迁移**（此后 §22–§30 依次用到 012–015）。
2. `write_enabled = true` 要求 `readonly = false`；创建 / 更新时两者不一致 ⇒ **400**（`Validation`），错误消息指明字段名，不回显连接信息。
3. 连接池：`write_enabled` 的数据源额外建**独立读写池**（不复用只读池的连接）。只读池保持 `SET LOCAL default_transaction_read_only = on` / `START TRANSACTION READ ONLY`；写池**不**设置只读。
4. 指纹（§9.5.1）纳入 `write_enabled`：变更后 30s 对账自动重建/移除；写池健康状态独立上报，写池不可用只影响本工具。
5. `write_enabled` 落库、进 `DataSourceSpec`、进 API DTO（创建/更新/详情/列表）。

### 20.3 授权

1. `Permission` 由 **6 增至 7**，新增 wire 名 `db:write`；回退矩阵（未配置任何 `role_grants` 时）**仅 admin**。
2. `role_grants.kind = 'operation'` 可显式授予 operator / viewer（`allow = true`）；`kind = 'tool'` 的 `allow = false` 同样能收窄本工具。
3. 判定顺序沿用 §18.1，不新增分支点：租户归属（404）→ `datasource` 层 grant → `tool:call` → `db:write`（403）→ 数据源/全局开关与策略（404 / 409）。
4. 管理 REST `POST /api/v1/mcp/tools/{name}/call` 走同一条链，**不因是 REST 放宽**。

### 20.4 执行语义

1. **解析**：用 `sqlparser` 整串解析并拆成 N 条语句，逐条在**同一连接**顺序执行（**不启用**数据库原生多语句协议）。空串 / 仅空白 / 解析失败 ⇒ 400（`SqlRejected`）。
2. **分类** `kind ∈ {dml, ddl, tcl, call, other}`：DML = `INSERT/UPDATE/DELETE/MERGE/TRUNCATE`；DDL = `CREATE/ALTER/DROP/RENAME/COMMENT`；TCL = `BEGIN/COMMIT/ROLLBACK/SAVEPOINT`；CALL = `CALL/DO/EXECUTE`；其余归 `other`（`SET`、`ANALYZE`、`VACUUM` 等）。
3. **失败语义**：某条失败即停止后续语句；已执行语句在自动提交下**不会**回滚，返回 `committed = "partial"`（全部成功 `"all"`，第一条即失败 `"none"`）。调用方必须按 `statements[*].error` 判定，不得只看 HTTP 状态。**事务内**语义不同：失败即自动 `ROLLBACK`（§20.5.4 #3）。
4. **schema 允许列表**沿用 §8.3：语句中所有限定名的 schema 必须 ∈ `allowed_schemas`，否则 `SqlRejected`（整串拒绝，不执行任何一条）。
5. **主机能力 denylist（不可配置、恒拒，整串拒绝）**：`COPY ... FROM/TO PROGRAM`、`pg_read_file`/`pg_read_binary_file`/`pg_write_file`/`pg_ls_dir`、`lo_import`/`lo_export`、`LOAD_FILE`、`LOAD DATA [LOCAL] INFILE`、`INTO OUTFILE`/`INTO DUMPFILE`、SQLite `ATTACH`/`DETACH`、`VACUUM INTO`。理由：这些是主机文件系统 / 进程能力，不是数据库数据面能力，放开等同 RCE 面。错误码 `SqlRejected`，消息点名命中的规则。
6. **上限**：`timeout_secs`（调用级，沿用 §10）、`max_bytes`（回传结果，沿用 §19.1 口径）；`max_rows` 不适用（写不返回全表）；`qps` 按调用计；`daily_quota` 按**调用**计一次（不按语句数）。
7. **确认**：`confirm_required = true` 时缺 `{"confirm": true}` ⇒ 409（沿用 §10）。产品默认：新建策略建议置 `true`，前端开关默认开。
8. **结果形状**（`structured_content`，同时声明 `output_schema`，§16.2）：

```json
{
  "committed": "all",
  "statements": [
    {
      "index": 0,
      "kind": "dml",
      "rows_affected": 3,
      "duration_ms": 12,
      "columns": ["id"],
      "rows": [[1]],
      "truncated": false,
      "additional_result_sets": 0,
      "error": null
    }
  ]
}
```

`ddl` / `tcl` 的 `columns` / `rows` 为空数组；`rows_affected` 取驱动报告值（DDL 常为 0）。`error` 为 `{code, message}` 时该语句失败且停止。

`additional_result_sets`（2026-10-28 追加，**加法变更**，见 §20.10）：一条语句产生多个结果集时（当前只有 MySQL 的 `CALL`），`columns` / `rows` 只承载**第一个**结果集，其余仅计数。PG / SQLite 恒为 `0`（PG 的 `CALL` 不返回结果集，`DML … RETURNING` 只有一组）。旧客户端忽略该字段即与 P1 行为一致。

事务相关调用另在**顶层**追加可选的 `transaction` 对象（2026-10-28 追加，形状见 §20.5.2）；自动提交调用不出现该字段，与 P1 字节级一致。

### 20.5 事务（P2b，独立 PR；2026-10-28 订正后冻结）

> **订正（2026-10-28，2026-11-04 补注）**：本节初稿写「依赖 MCP 会话（`Mcp-Session-Id`）+ `(tenant, user, datasource)` 三维键钉住一条连接」。该前提对当时采用的 `2026-07-28`（**无状态**，已移除协议级会话与 `Mcp-Session-Id`，§6.1）**不成立**；即便 2026-11-04 起 rmcp 也支持 `2025-06-18` 的有状态会话，MCP 会话仍是**传输层**标识，网关只在会话建立时钉租户、不做事务绑定。若退化为三维键，**同一用户的两个并发会话会串进同一条事务**——这是数据正确性事故，不接受。故改为**平台签发显式句柄**，对协议零依赖。

#### 20.5.1 句柄与开关

1. 事务由**平台签发的 `transaction_id`** 标识：`tx_` + 26 位小写字母数字，服务端随机生成，**不含**租户 / 数据源 / 时间信息，不可推断，也不承载权限（每次调用重新判定）。
2. 新增**部署级开关** `mcp.session_transactions_enabled`（`config/default.yaml` + `McpConfig`，缺省 `false`）。它**不改变 `tools/list` 可见性**（四重门仍按 §20.1 判定），只决定 TCL 语句是否放行：
   - `false` ⇒ 与 P1 完全一致：`BEGIN/COMMIT/ROLLBACK/SAVEPOINT` 一律 400 `TransactionControlUnsupported`；
   - `true` ⇒ 按下文语义执行。
3. 事务**只作用于写池**（§20.2 #3）。只读池是另一条连接，看不到未提交的改动——这是设计意图，不是缺陷。
4. 本组配置**启动时读取**（非热更新）；改开关或超时需要重启。

#### 20.5.2 输入与输出形状（加法）

1. 入参新增**可选** `transaction_id: string`（`schema_for("execute_statement")` 增该字段；`required` 仍只有 `sql`；`additionalProperties: false` 不变）。
2. 出参新增**可选**顶层 `transaction` 对象，**仅在涉及事务的调用中出现**（自动提交调用不出现该键，与 P1 字节级一致）：

```json
{
  "committed": "pending",
  "transaction": {
    "id": "tx_ab12cd34ef56gh78ij90kl12mn",
    "state": "open",
    "idle_expires_in_secs": 60,
    "lifetime_expires_in_secs": 600
  },
  "statements": []
}
```

（`statements` 数组的形状与 §20.4 #8 完全一致，示例中略。）

`state ∈ { open, committed, rolled_back, aborted }`；两个 `*_expires_in_secs` 是**剩余**秒数（取整），**仅 `state = open` 时出现**。

3. `committed` **新增取值 `pending`**：事务内调用（`BEGIN`、携带 id 的普通语句、`SAVEPOINT`）恒为 `pending`——语句成功但尚未持久化。只有 `COMMIT` 所在调用按提交结果回 `all` / `none`；`ROLLBACK` 所在调用回 `none`。

#### 20.5.3 生命周期

1. **开启**：`sql` 为**单条** `BEGIN` / `START TRANSACTION`，且未携带 `transaction_id` ⇒ 从写池取出**一条连接**并钉住，返回 `transaction.id`、`state = open`。
2. **延续**：后续调用携带 `transaction_id` ⇒ 在**同一条连接**上执行，不重新取连接、不自动提交。`COMMIT` / `ROLLBACK` / `SAVEPOINT` 系列同样作为 `sql` 发送并携带同一 id。
   **方言注意（2026-11-16）**：MySQL 的 `BEGIN` / `COMMIT` / `ROLLBACK` 以及部分 DDL（如 `CREATE PROCEDURE`）在预处理协议下报 **1295** `This command is not supported in the prepared statement protocol yet`；写路径必须走**简单协议**（`raw_sql`）。该细节对客户端不可见，`sql` / `transaction_id` 形状与错误码不变。
3. **结束**：`COMMIT` ⇒ 提交并归还连接（`state = committed`）；`ROLLBACK` ⇒ 回滚并归还（`state = rolled_back`）。两者之后该 id **立即作废**，再用 ⇒ 404 `TransactionNotFound`。
4. **空闲超时**：距该事务**上一次调用的结束**超过 `mcp.transaction_idle_timeout_secs`（缺省 **60**）⇒ 自动 `ROLLBACK` 并归还连接，id 作废。
5. **总时长上限**：自 `BEGIN` 起超过 `mcp.transaction_max_lifetime_secs`（缺省 **600**）⇒ 同上，**无论是否活跃**。
6. **重启即丢弃**：事务状态**只存进程内存**，不持久化、不跨副本。重启时**不**对打开的事务补 `COMMIT`——连接断开由数据库自身回滚。
7. **多副本**：`transaction_id` 绑定签发它的副本。无会话粘性时，携带 id 的调用落到别的副本 ⇒ 404 `TransactionNotFound`。**这类部署必须保持开关为 `false`**；本契约不提供跨副本共享事务状态，也不做重试或「迁移事务」。
8. **并发上限**：单数据源同时打开的事务数 ≤ `max(1, min(写池 max_connections - 1, mcp.max_open_transactions_per_datasource))`（配置缺省 **4**）。超限 ⇒ 409 `TransactionLimitReached`，**不排队**等 `acquire_timeout`（否则表现为 5s 后一次莫名超时，且掩盖资源问题）。
9. **过期判定必须两路**：①后台清理循环固定 **30s** tick（§14.1 #16）；②每次携带 id 的调用**先做惰性判定**。只靠后台 tick 会把最长 30s 的过期窗口当成有效事务。

#### 20.5.4 失败与安全语义

1. **TCL 只允许单语句调用**：一个 `sql` 串里含 TCL 且语句数 > 1（如 `BEGIN; INSERT …; COMMIT`）⇒ 400 `TransactionRejected`，**一条都不执行**。理由：部分成功会留下「事务是否已开启」不可判定的状态。
2. **句柄错误一律 404 `TransactionNotFound`**：未知 / 已结束 / 已过期 / 属其它租户或用户，**四种情况同码同文案**（不区分，避免句柄探测，口径同 §18.1）。
3. **事务内任一语句失败或超时** ⇒ 平台**自动 `ROLLBACK`**、归还连接、id 作废；本次调用返回 `committed: "none"` + `transaction.state = "aborted"`。理由：失败后连接状态已不可信，留着让调用方「稍后再 COMMIT」只会掩盖半失败。
4. `SAVEPOINT` / `RELEASE SAVEPOINT` / `ROLLBACK TO SAVEPOINT` 只能在已打开的事务内使用；无 id / id 无效 ⇒ 400 `TransactionRejected`。
5. **不支持嵌套 / 重入**：在同一 `transaction_id` 上再发 `BEGIN` ⇒ 400 `TransactionRejected`（各数据库的 `BEGIN` 语义不一致：PG 只告警、MySQL 隐式提交，不能靠方言兜底）。
6. **四重门与租户硬边界在每一次携带 id 的调用上重新判定**：策略被关 / 权限回收 / 开关关闭 ⇒ 404，**并同时回滚该事务**（不允许留下无人能结束的悬挂事务）。
7. denylist / schema 白名单 / 语句上限口径不变，逐条照旧生效。语句被**拒绝**（400 / 403）时未执行任何语句，事务保持 `open`，id 仍可用。
8. 事务期间连接断开 / 写池不可用 ⇒ 该 id 作废（后续 404），本次调用按数据库错误返回；**不重连、不重放**（重放可能重复写入）。

#### 20.5.5 配置项（`McpConfig` + `config/default.yaml`）

| 键 | 缺省 | 约束 |
|---|---:|---|
| `mcp.session_transactions_enabled` | `false` | 关闭时 TCL 恒 400（P1 行为） |
| `mcp.transaction_idle_timeout_secs` | `60` | `> 0` 且 `≤ lifetime` |
| `mcp.transaction_max_lifetime_secs` | `600` | `> 0` |
| `mcp.max_open_transactions_per_datasource` | `4` | `≥ 1`；实际生效值再被写池容量夹紧（#8） |

违反约束 ⇒ 启动时 `Config` 错误（fail-fast），不静默夹紧。

### 20.6 审计与指标

1. **每条语句一条 `audit_logs`**：`tool = <datasource_id>_execute_statement`、`arguments.sql`（截断 4096 字符，以 `…` 结尾）、`arguments.index`、`status ∈ {ok, error, rejected}`、`duration_ms`。
2. `rows_affected` 写入 `arguments.rows_affected`，**不改 `audit_logs` 列结构**（D2 的 `error_reason` 仍按 §19.4 落地）。
3. 被 denylist / schema / 权限 / 开关拒绝的调用同样落审计（`rejected`），便于事后追责。
4. 指标：`platform_privileged_statements_total{db_type,kind,outcome}`，`outcome ∈ {ok,error,denied}`（§6 前缀 `platform_`）。
5. **事务调用沿用逐语句审计**：`BEGIN` / `COMMIT` / `ROLLBACK` / `SAVEPOINT` 各落一条（`kind = tcl`），并在 `arguments.transaction_id` 记录句柄（**不改 `audit_logs` 列结构**）。事务被自动回滚（超时 / 失败）时，回滚本身**不单独**记审计，失败语句那条已带 `status = error`。
6. 新增指标 `platform_privileged_transactions_total{db_type,outcome}`，`outcome ∈ {began, committed, rolled_back, aborted, expired, rejected}`（`aborted` = 语句失败自动回滚，`expired` = 空闲/总时长超时回收，`rejected` = 超并发上限或未开启开关）。

### 20.7 管理面与前端

1. 数据源 DTO 增 `write_enabled: bool`（创建/更新/详情/列表）；`write_enabled=true` 且 `readonly=true` ⇒ 400。
2. 策略端点 `GET/PUT /api/v1/mcp/tools/{name}/policy` 支持 `execute_statement`（`resolve_qualified` 形状不变，§18.3）。
3. 前端：数据源表单新增「允许写操作（危险）」开关（默认关、开启需二次确认、i18n `zh-CN` / `en-US`）；`/mcp-tools` 对写工具加危险标记与 `kind` 提示；审计页无需改动（D2 负责可读性）。
4. e2e 至少两条：默认关 ⇒ 工具不可见；开启（含全局开关与策略）⇒ 可调用且审计可见。
5. **事务不新增管理面 / 前端**：无 UI，无 DTO 变更，开关只在 YAML / `McpConfig`。唯一的对外可见变化是写工具 description——开关打开时追加一行事务用法（单条 `BEGIN` 开启并返回 `transaction_id`；后续调用携带该 id；`COMMIT` / `ROLLBACK` 携带同一 id 结束），开关关闭时不追加，与 P1 文案**逐字节一致**。

### 20.8 兼容性

- **默认全关**：升级后行为零变化；`tools/list` 不变；旧客户端忽略新字段。
- **响应字段加法**（2026-10-28）：`execute_statement` 的每条语句结果新增 `additional_result_sets`；只增不改，旧客户端忽略即与 P1 等价（P1 行为 = 该字段恒 `0`）。
- 破坏性：`Permission::ALL` 由 6 变 7（穷举测试需同步）；新增列有默认值，无需回填。
- 回滚：置 `mcp.privileged_write_enabled=false` 即整体关闭，无需回滚迁移。
- 与 §19 的关系：B2 的 `QueryLimits` 只服务只读路径；写路径复用同一 `max_bytes` 口径，不复用只读守卫。
- **P2b 订正（2026-10-28，加法）**：① 入参新增可选 `transaction_id`，出参新增可选顶层 `transaction`；② `committed` 新增取值 `pending`——**只在开关打开且确实使用事务时出现**，P1 行为下旧客户端永远看不到，故不构成行为变更；③ 新增 4 个配置键（§20.5.5）与 1 个指标 `platform_privileged_transactions_total`；④ 写工具 description 在开关打开时追加事务用法（关闭时与 P1 逐字节一致）；⑤ **协议侧零依赖**：不要求客户端为事务提供任何会话头；`2026-07-28` 握手仍为 `server/discover`，`2025-06-18` 走 `initialize` 会话，两者的事务都不绑定会话。
- **偏离原设计的说明**：初稿的事务依赖 `Mcp-Session-Id`，与 `2026-07-28`（无状态、无协议级会话）冲突；`2025-06-18` 虽带会话，但会话是传输层标识、网关不做事务绑定。改显式句柄后，原「多副本需会话粘性」的要求降级为「多副本必须保持开关关闭」，失效模式从**静默串事务**变成**显式 404**。
- 回滚（P2b）：置 `mcp.session_transactions_enabled=false` 并重启即回到 P1；已打开的事务随进程重启丢弃，无需回滚迁移、无库表变更。

### 20.9 反向用例（去掉改动就变红）

- 去掉全局开关判定 ⇒ `privileged_tool_hidden_when_globally_disabled`
- 去掉 `write_enabled` 判定 ⇒ `privileged_tool_hidden_when_datasource_readonly`
- 去掉 `db:write` 判定 ⇒ `operator_cannot_call_privileged_tool`
- 去掉「未配置策略 = disabled」⇒ `privileged_tool_needs_explicit_policy`
- 去掉 denylist ⇒ `copy_program_is_rejected`
- 真 PG16：`write_pool_executes_insert_and_read_pool_still_denies`（同一数据源，写池可写、只读池仍拒写）
- 去掉事务开关判定（恒放行 TCL）⇒ `tcl_rejected_when_transactions_disabled`
- 去掉单语句 TCL 限制 ⇒ `batch_with_tcl_is_rejected`
- 去掉句柄的租户 / 用户校验 ⇒ `transaction_handle_is_not_portable_across_tenants`
- 去掉空闲超时回收 ⇒ `idle_transaction_is_rolled_back`（真 PG16：`BEGIN` + `INSERT` 后等过 TTL，行**不落库**）
- 去掉「失败即回滚」⇒ `failed_statement_aborts_the_transaction`（后续 `COMMIT` 回 404，且先行语句未落库）
- 去掉「结束即归还连接」⇒ `commit_releases_the_connection`（做「事务上限 + 1」轮 `BEGIN`/`COMMIT` 仍全部成功，池不枯竭）

### 20.10 分期

- **P1（本契约首个实现 PR）**：四重门 + 读写池 + 多语句自动提交（DML/DDL/CALL/other）+ denylist + 逐语句审计 + 指标 + 管理面/前端开关。TCL 恒 400。
- **P2a（2026-10-28 交付）**：存储过程多结果集——只回第一个结果集到 `columns` / `rows`，其余记在 `statements[*].additional_result_sets` 计数。实际能产生多结果集的只有 MySQL `CALL`（PG 的 `CALL` 不返回结果集），PG / SQLite 恒 `0`。
- **P2b（待做，独立 PR）**：显式事务句柄（§20.5，2026-10-28 订正：不依赖 `Mcp-Session-Id`，改为平台签发 `transaction_id`）。**非目标**（不在本 PR 范围）：单次调用内跑完 `BEGIN…COMMIT`、跨副本分享事务状态、显式隔离级别控制、连接池级事务复用。

## 21. M12 A2 权限点拆分 + 防自提权（2026-10-28 冻结）

> 依据 `docs/dev-plan-v4.md` §4 A2。目标：把「用户管理 / 角色授权 / 系统设置」从一个 `settings:manage` 拆开，并堵住两条自提权路径。本节为**冻结**段落，实现方不得自创词表项或错误码。

### 21.1 权限点（词表 7 → 9）

- 新增 **`user:manage`** 与 **`role:manage`**；`Permission::ALL` 顺序固定为：`datasource:read` / `datasource:write` / `tool:call` / `audit:read` / `settings:manage` / `user:manage` / `role:manage` / `tenant:manage` / `db:write`。
- **回退矩阵**：两者均仅 **admin** 拥有（与 `settings:manage` 相同）。空 `role_grants` 时租户行为不变。
- **端点映射**（单一来源仍是 `GrantStore::authorize_operation`）：

| 端点 | 权限点（本批后） | 本批前 |
|---|---|---|
| `/api/v1/users*`（列表 / 创建 / 改角色 / 删除） | `user:manage` | `settings:manage` |
| `/api/v1/roles/{role}/grants`（GET / PUT） | `role:manage` | `settings:manage` |
| `/api/v1/settings*` | `settings:manage` | 不变 |
| `/api/v1/api-keys*`、`/api/v1/mcp/tools/{name}/policy` | `settings:manage` | 不变（本批不拆） |

### 21.2 防自提权

1. **改自己的角色**：`PATCH /api/v1/users/{id}/role` 且 `{id}` == 调用者 `ctx.user_id` ⇒ **409**，消息 `you cannot change your own role`。判定**先于**任何存储调用；即使目标角色与当前相同也拒绝（规则简单、无歧义）。
2. **改自己角色的授权**：`PUT /api/v1/roles/{role}/grants` 且 `{role}` == 调用者 `ctx.role` ⇒ **409**，消息 `you cannot edit grants for your own role`。判定顺序：**先**既有「admin 不可改写」400，**再**本规则。
   理由：只拆权限点不够——一个被授予 `role:manage` 的 operator 仍可给自己的角色加 `settings:manage` / `db:write`，等于绕过拆分。
3. 既有规则保持不变：删除自己 ⇒ 409；最后一个 admin 的降级 / 删除 ⇒ 409（§5.3）。

### 21.3 兼容性

- **空授权表**：admin 三条都由 admin 持有 ⇒ 端点行为与拆分前一致；operator / viewer 仍全部 403。
- **有意的收紧（1 处）**：已显式给非 admin 角色授予 `settings:manage` 的租户，升级后该角色**不再**能管理用户 / 角色授权，需改授 `user:manage` / `role:manage`。`settings:manage` 自身语义（系统设置、API Key、工具策略）不变。
- 无数据库迁移：`role_grants.target` 是自由文本，`operation` 目标在校验时对照 `Permission::ALL`（§11.1）。
- wire 形状与错误码族（400/403/404/409）不变。

### 21.4 前端

- `/roles` 的 operation 词表（`frontend/src/types/roles.ts::OPERATIONS`）增加 `user:manage` / `role:manage`，与 `Permission::ALL` 保持一致。
- 不新增页面、不改路由；按钮可见性仍以服务端 403 为准。

### 21.5 验收与反向用例（去掉改动就变红）

- `users_endpoints_require_user_manage_not_settings_manage`：仅持 `settings:manage` 的 operator 调 `GET /users` ⇒ **403**；把映射改回 `settings:manage` ⇒ 该用例变红（200）。
- `admin_cannot_change_their_own_role`：去掉自改守卫 ⇒ 用例变红（200 / 落库）。
- `role_grants_cannot_be_self_edited`：去掉自改守卫 ⇒ 用例变红（写入成功）。
- `an_empty_store_reproduces_the_legacy_matrix`：穷举 `Permission::ALL`，新增两个词表项自动覆盖。

## 22. M12 A1 管理员变更审计 + 回滚（2026-10-28 冻结；v1 范围）

> 依据 `docs/dev-plan-v4.md` §4 A1。回答两个问题：「谁改了权限」与「能不能回滚」。**v1**（本日）覆盖用户与角色授权；**v2**（2026-10-28 增补）增加 `settings.update` 与前端页面 `/admin-changes`；**v3**（2026-10-29 增补）覆盖**数据面**：数据源（建 / 改 / 启停 / 删）与工具策略；**v3b**（2026-10-29 增补）覆盖**身份面与外部目标**：租户、API Key、外部 MCP 目标（见 §22.8）。

### 22.1 存储与动作

迁移 `012_admin_changes.sql`：

```sql
CREATE TABLE admin_changes (
    id BIGSERIAL PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    actor_user_id TEXT,
    actor_role TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT,
    before JSONB,
    after JSONB,
    reversible BOOLEAN NOT NULL DEFAULT FALSE,
    rolled_back_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_admin_changes_tenant_time ON admin_changes(tenant_id, created_at DESC, id DESC);
```

| action | target | before / after | reversible |
|---|---|---|---|
| `user.create` | 新用户 id | `before = null`；`after = {username, role}` | 否 |
| `user.role` | 用户 id | `{role}` → `{role}` | **是** |
| `user.delete` | 用户 id | `{username, role}` → `null` | 否（凭证不可复原） |
| `role_grants.replace` | 角色名 | `[{kind,target,allow}]` → `[{kind,target,allow}]` | **是** |
| `settings.update` | `settings` | 本次请求涉及的键：值或 `null`（此前不存在）→ 新值 | **是**（v2） |
| `admin_change.rollback` | 被回滚的 change id | `{consumed_change}` → `{action,target}` | 否 |
| `datasource.create`（v3） | 数据源 id | `before = null`；`after = snapshot` | 否（删除会级联清策略/授权，凭证不可复原） |
| `datasource.update`（v3） | 数据源 id | `snapshot` → `snapshot` | **是** |
| `datasource.status`（v3） | 数据源 id | `{status}` → `{status}` | **是** |
| `datasource.delete`（v3） | 数据源 id | `snapshot` → `null` | 否（级联删除不可复原） |
| `tool_policy.update`（v3） | `<target>_<tool>` 限定名 | `{datasource_id, tool, policy}` → 同形状；`policy = null` 表示此前无策略行 | **是** |
| `tenant.create`（v3b） | 租户 id | `null` → `{id,name}` | 否（回滚等同于删租户，语义危险） |
| `tenant.update`（v3b） | 租户 id | `{name}` → `{name}` | **是** |
| `tenant.delete`（v3b） | 租户 id | `{id,name}` → `null` | 否（级联删除 + 审计归档不可复原） |
| `api_key.create`（v3b） | key id | `null` → `{name, role, datasource_ids}` | **是**（回滚 = 吊销该 key） |
| `api_key.revoke`（v3b） | key id | `{name, role, revoked_at}` → `{revoked:true}` | 否（不复活已吊销密钥） |
| `mcp_external.create`（v3b） | 目标 id | `null` → `{name,url,transport,enabled,auth_kind}` | **是**（回滚 = 删除该目标） |
| `mcp_external.delete`（v3b） | 目标 id | 同上 → `null` | 否（`auth_ref` 不可复原） |
| `user.revoke_tokens`（v3c，§23） | 用户 id | `{token_version}` → `{token_version}` | 否（吊销后必须重登） |

### 22.2 写入时序

- 在原写操作**成功提交之后**记录；一条写操作一条记录。
- 记录失败只 `warn!`（含 `action`），**不回滚业务写**、不改变响应状态——与 §17 审计同口径；告警看该日志（§22.5）。
- `actor_user_id` = `ctx.user_id`（API Key 为空），`actor_role` = `ctx.role`，`tenant_id` = `ctx.tenant_id`。

### 22.3 读取

- `GET /api/v1/admin-changes?action=&page=&page_size=`，权限 **`audit:read`**；仅本租户；`created_at DESC, id DESC`；返回 `{items,total,page,page_size}`，条目字段即 §22.1 的列。
- `action` 为精确匹配、可选；非法分页沿用 §2 的收敛规则。

### 22.4 回滚

- `POST /api/v1/admin-changes/{id}/rollback`，权限按动作映射：`user.role` → **`user:manage`**；`role_grants.replace` → **`role:manage`**；`settings.update` → **`settings:manage`**（v2）；`datasource.update` / `datasource.status` → **`datasource:write`**；`tool_policy.update` → **`settings:manage`**（v3）；`tenant.*` → **`tenant:manage`**（且调用者须属 default 租户）；`api_key.*` → **`settings:manage`**；`mcp_external.*` → **`datasource:write`**（v3b）。
- **404**：id 不存在 / 跨租户（不泄露存在性）；**400**：不可回滚（`reversible=false` 或未知动作）；**409**：已回滚过、或触发原端点守卫（最后一个 admin、改自己角色、admin 角色不可收窄、改自己角色的授权）。
- 先应用 `before`，成功后再 `rolled_back_at = NOW()`；重复回滚幂等（同一 `before`）且败者 409。
- 回滚本身追加一条 `admin_change.rollback`（不可再回滚）。

### 22.5 兼容性与观测

- 纯新增表与端点；既有响应、错误码、授权矩阵不变。
- 记录失败仅 `warn!`（`could not record admin change`, 带 `action`）。
- **v3 / v3b 范围（2026-10-29）**：v3 覆盖 `datasource.*` 与 `tool_policy.update`（§22.7）；v3b 覆盖 `tenant.*` / `api_key.*` / `mcp_external.*`（§22.8）。**本表仍不做跨租户汇总**：`GET /api/v1/admin-changes` 只返回调用者租户的行；跨租户的只读视图是**另一条路由**（§29 计数汇总、§30 支持访问），且都不返回本表的明细。
- **settings 回滚细节（v2）**：`before` 为 `null` 的键表示此前不存在，回滚时**删除该键**而不是写入 null；这类键的运行时热配置不会自动回退（重启 / 下次热加载生效）。

### 22.6 验收与反向用例

- `role_change_is_recorded_and_rolled_back`：改角色 → 列表出现 `user.role`（before/after 正确）→ 回滚恢复 → 二次回滚 409。去掉记录调用 ⇒ 变红。
- `role_grants_change_is_recorded_and_rolled_back`：授权替换 → 记录 → 回滚恢复为空。
- `rollback_requires_the_matching_permission`：operator 可读列表、回滚 403。去掉回滚鉴权 ⇒ 变红。
- `non_reversible_change_cannot_be_rolled_back`：`user.create` 回滚 400。
- `settings_change_is_recorded_and_rolled_back`（v2）：改 `rate_limit.global_qps` 50→60 → 记录 before/after → 回滚恢复 50。去掉记录调用 ⇒ 变红。
- `datasource_update_is_recorded_and_rolled_back`（v3）：改 name / allowed_schemas → 记录 `datasource.update` → 回滚恢复 → 二次回滚 409；断言 before/after **不含** `credential_enc` / `password`。去掉记录调用 ⇒ 变红。
- `datasource_status_is_recorded_and_rolled_back`（v3）：enabled→disabled → 记录 `datasource.status` → 回滚回 enabled。
- `tool_policy_change_is_recorded_and_rolled_back`（v3）：首次 PUT（before=null）→ 回滚删除策略行（GET 回默认）→ 再次 PUT 后回滚恢复旧策略。
- `datasource_rollback_requires_datasource_write`（v3）：无 `datasource:write` 的角色回滚 403。去掉回滚鉴权 ⇒ 变红。
- `tenant_update_is_recorded_and_rolled_back`（v3b）：改名 → 记录 `tenant.update` → 回滚恢复旧名 → 二次回滚 409。
- `api_key_create_is_recorded_and_rolled_back`（v3b）：签发 → 记录 `api_key.create`（before = null，after 不含明文 / hash）→ 回滚后该 key 变为已吊销。
- `mcp_external_create_is_recorded_and_rolled_back`（v3b）：注册外部目标 → 记录 → 回滚后 `GET /api/v1/mcp/external` 不再包含它。
- `identity_rollback_requires_matching_permission`（v3b）：无 `tenant:manage` / `datasource:write` 的角色回滚对应动作 403。
- `revoke_tokens_is_recorded_but_not_reversible`（v3c，§23）：吊销 → 记录 `user.revoke_tokens` → 回滚 400。
- 前端 `/admin-changes`：列表 + action 筛选 + 详情（before/after）+ 可回滚项的确认按钮；`pnpm verify` 通过。

### 22.7 数据面快照与回滚（v3，2026-10-29）

`snapshot` 形状（`datasource.*` 的 before / after）：`{name, db_type, host, port, database, username, pool_config, readonly, write_enabled, allowed_schemas, status, credential_kind, tags}`。

- `tags` 于 2026-11-06 追加（§36）；回滚时按 `before.tags` 整体恢复，缺失字段视为空数组（旧记录兼容）。

- `credential_kind` **只记** `credential_ref.type`（`env` / `vault` / `k8s` / `encrypted` / `inline`）；**绝不记录** `credential_ref.var` / `.value`、`credential_enc`、`key_version` 或任何密码明文——审计表对 `audit:read` 可见。
- `datasource.create` 实际是 upsert：若覆盖了**同租户既有行**，改记 `datasource.update`（`before` = 被覆盖快照），保持「一条写操作一条记录」。
- `datasource.update` 回滚：按 `before` 的**非凭证字段**重写该行并重新注册连接池；**凭证保持当前值**。凭证不入日志，因此不回滚凭证——这是有意偏离，回滚后如需换回旧凭证，走一次正常 PUT。
- `datasource.status` 回滚：状态改回 `before.status`（`enabled` 重新开池，其余摘池）。
- `tool_policy.update` 回滚：`before.policy = null` ⇒ **删除该策略行**（恢复 §10「未配置即默认」）；否则按 `before.policy` upsert，并刷新策略缓存。`before.datasource_id` / `.tool` 是回滚定位键，不从限定名反解（数据源 id 可含下划线）。
- **404**：目标数据源已不存在 / 跨租户；**400**：`before` 形状损坏或字段不可解析；**409**：该 change 已回滚过。回滚同样追加一条 `admin_change.rollback`。

**兼容性**：纯加法（新 action 取值 + 新回滚分支），v1 / v2 行为逐字节不变；无迁移、无表结构变更。前端 `ACTIONS` 词表追加 5 项；后端仍按 `action` 精确匹配，旧前端只是筛不到新动作，不会报错。

### 22.8 身份面与外部目标（v3b，2026-10-29）

`tenant.*` / `api_key.*` / `mcp_external.*` 的留痕与回滚（动作表见 §22.1，权限见 §22.4）。

**快照形状**

- 租户：`{id, name}`。
- API Key：`{name, role, datasource_ids}`；`api_key.revoke` 的 before 追加 `revoked_at`（此前为 `null`），after 为 `{revoked: true}`。**不含** 明文、hash、`key_prefix`。
- 外部目标：`{name, url, transport, enabled, auth_kind}`；`auth_kind` 只记 `auth_ref.type`（`env` / `vault` / `inline` …），**不记** `.var` / `.value`。

**回滚语义**

- `tenant.update`：按 `before.name` 改名并刷新列表；租户已不存在 ⇒ 404（不泄露跨租户存在性）。守卫与原端点一致：`tenant:manage` + 调用者属 default 租户。
- `api_key.create`：吊销该 key（`revoke_in_tenant`，幂等）；key 不存在 ⇒ 404。**回滚不恢复明文**，只是让误发的 key 立即失效——这也是把它标为可逆的唯一理由。
- `mcp_external.create`：删除该目标并刷新联邦快照（`refresh_federation`）；目标已不存在 ⇒ 404。
- `tenant.create` / `tenant.delete` / `api_key.revoke` / `mcp_external.delete` **不可回滚**：分别是「删租户语义」「级联删除 + 归档」「不复活已吊销密钥」「`auth_ref` 不可复原」。回滚这类行仍返回 **400**（`reversible = false`）。

**兼容性**：纯加法（新 action 取值 + 新回滚分支），v1 / v2 / v3 行为逐字节不变；无迁移、无表结构变更。前端 `ACTIONS` 词表追加 7 项，旧的 action 值不受影响。

## 23. M12 A3 令牌吊销与降权即时生效（2026-10-29 冻结）

> 依据 `docs/dev-plan-v4.md` §4 A3。现状：JWT 有效期 1 小时，角色 / 归属只存在于 claim 里，降权或删号后旧令牌仍可用满 1 小时。本节把「每请求按共享 PostgreSQL 复核身份」冻结为契约——多副本无需协调，因为所有副本读同一张 `users` 表。

### 23.1 存储与令牌

- 迁移 `013_user_token_version.sql`：`ALTER TABLE users ADD COLUMN token_version INTEGER NOT NULL DEFAULT 0;`（无索引，主键查询已覆盖）。
- `Claims` 新增 `ver: u32`（序列化名 `ver`，`#[serde(default)]` ⇒ 缺失按 `0`）。登录签发时写入该用户当前的 `token_version`。
- `UserRepo::bump_token_version(tenant_id, id)` 原子自增并返回新值；用户不存在 / 跨租户 ⇒ `None`。

### 23.2 每请求复核（REST 与 MCP 同一口径）

验签通过后，按 `sub` 查一次 `users`：

| 情况 | 结果 |
|---|---|
| 用户不存在（已删除） | **401** |
| `users.token_version != claims.ver` | **401**（已吊销） |
| 通过 | `TenantContext.tenant_id / role` **取自数据库行**；`datasource_ids` 仍取自 claim |

- 失败一律映射为 401，不区分原因（不泄露用户是否存在）。
- 复核是**每次请求**的（无进程内缓存），与 API Key 路径（§18.2）同量级：一次主键查询。
- 生效语义：角色变更、用户删除、显式吊销均在**下一个请求**生效，无需等待令牌过期。

### 23.3 吊销端点

`POST /api/v1/users/{id}/tokens/revoke`：权限 **`user:manage`**，仅本租户（跨租户 404），成功 **204**，原子 `token_version += 1`。

- 幂等：重复调用继续 +1，仍 204；该用户所有已签发令牌立即失效，需重新登录。
- 角色变更**不**自动 bump：降权已由 §23.2 的库内角色即时生效，bump 只会无谓踢掉会话。
- 留痕：记 `user.revoke_tokens`（§22.1，`before/after = {token_version}`，不可回滚）。

### 23.4 装配

- `platform-auth` 定义 `IdentityGuard` trait（`async fn resolve(&Claims) -> Result<TenantContext, PlatformError>`），并提供 `NoopIdentity`（原样返回 claim，仅测试 / 无库场景）。
- `platform-gateway::DbIdentity` 用 `UserRepo` 实现该 trait。
- REST（`platform-admin::require_auth`）与 MCP（`JwtSdkAuthProvider` / `JwtAuth`）都持有同一个 guard；`platform-server` 启动时装配 `DbIdentity`。
- 未装配 guard 的实现（单元测试）保持纯 claim 解析——生产装配点只有 `platform-server`，并由 `tests/token_identity_http.rs` 覆盖真实路径。

### 23.5 可观测

- 新增 counter `platform_token_rejected_total{reason}`，`reason` ∈ `missing_user` / `version_mismatch`（REST 与 MCP 共用同一指标名）。

### 23.6 兼容性

- 旧令牌无 `ver` ⇒ 按 0 处理；迁移后既有用户 `token_version = 0`，**升级不强制重登**。
- 纯加法：无响应字段变化，无错误码变化（401 仍是 401）。
- 代价：每个受保护请求多一次主键查询；不含缓存，避免多副本失效窗口。

### 23.7 验收与反向用例

- `demoted_admin_loses_privileges_immediately`：admin 令牌 → 该用户被改为 viewer → 同一令牌调 `GET /api/v1/users` ⇒ **403**。反向：把角色取回 claim（忽略库内角色）⇒ 200，必红。
- `revoked_token_is_rejected`：登录 → `POST /users/{id}/tokens/revoke` → 同一令牌 ⇒ **401**。反向：去掉 `ver` 比较 ⇒ 200，必红。
- `deleted_user_token_is_rejected`：删除用户 → 同一令牌 ⇒ **401**。
- `legacy_token_without_ver_still_works`：手工签发不带 `ver` 的令牌（等价 0）⇒ 通过（兼容性）。
- `revoke_requires_user_manage`：operator 调吊销 ⇒ **403**。
- `revoke_tokens_is_recorded_but_not_reversible`：见 §22.6（v3c）。

## 24. M12 E3 用量可见（2026-10-29 冻结）

> 依据 `docs/dev-plan-v4.md` §4 E3。现状：`tool_usage_daily` 只被配额判定读来「算剩余额度」，控制台看不到任何用量。本节把它变成可查询的聚合视图。

### 24.1 端点

`GET /api/v1/usage?days=<1..=90>`（缺省 7），权限 **`datasource:read`**，**仅本租户**。

响应（`data`）：

```json
{
  "days": 7,
  "from": "2026-10-23",
  "to": "2026-10-29",
  "total": 1234,
  "by_day":        [ { "name": "2026-10-23", "calls": 10 } ],
  "by_tool":       [ { "name": "list_tables", "calls": 5 } ],
  "by_datasource": [ { "name": "ds1", "calls": 5 } ]
}
```

- `from` / `to` 为 UTC 日期（含两端），`to` = 今天；`days` 之外的时间窗**不返回**。
- `by_day` 按日期升序；`by_tool` / `by_datasource` 按调用数降序，**各取前 20**，同数按名称升序（稳定）。
- `by_tool.name` 是**裸工具名**（如 `list_tables`，与 `tool_usage_daily.tool_name` 一致）；数据源维度由 `by_datasource` 给出，两者不做拼接。
- `days` 非整数或不在 `1..=90` ⇒ **400**。
- 无数据 ⇒ `total = 0`、三个数组为空（不是 404）。

### 24.2 数据来源与口径

- 唯一来源是 `tool_usage_daily`（§10.2 的配额计数器），因此口径是**成功进入治理层的工具调用次数**：被限流 / 被策略拒绝 / 404 的调用**不计数**。
- **计数与配额解耦（2026-11-05 澄清）**：只要通过治理准入就计数，**无论该工具是否配置 `daily_quota`**；配置了配额的调用在准入前先校验预算，不配置的走同一张计数表。
- 只按 `tenant_id` 过滤；**本端点不做跨租户汇总**。平台级的跨租户视图在 §29 的独立路由上，且只含计数（不含工具 / 数据源明细）。
- 不做预聚合表、不加缓存：一张按 `(tenant_id, day)` 前缀扫描的小表，直接聚合。

### 24.3 兼容性

- 纯新增端点与响应；无迁移、无表结构变更、无既有响应变化。
- **2026-11-05 口径澄清**：此前实现只在工具配置 `daily_quota` 时累加计数，导致未配配额的工具在 `/usage` 恒为 0；现改为「准入即计数」。`by_tool.name` 明确为裸工具名。响应字段与错误码不变，升级无需迁移；存量计数保持原值。
- 指标/治理点：读取路径为只读聚合，不新增后台任务，因此按 DoD 不需要新指标。

### 24.4 验收与反向用例

- `usage_summary_aggregates_by_day_tool_and_datasource`：同一租户造 3 天 / 2 工具 / 2 数据源的行，断言 `total`、`by_day` 升序、`by_tool` 降序、`by_datasource` 汇总正确。
- `usage_summary_is_tenant_scoped`：另一租户写入更大的计数，断言不出现在本租户响应里。**反向**：去掉 `tenant_id` 过滤 ⇒ 该用例变红。
- `usage_rejects_out_of_range_days`：`days=0` 与 `days=91` ⇒ 400。
- `usage_defaults_to_seven_days`：不传 `days` ⇒ `days=7`、`to=from+6`。
- `dispatch_counts_usage_without_a_daily_quota` / `record_usage_counts_calls_without_a_daily_quota`：未配置 `daily_quota` 的工具，准入后同样计数。**反向**：去掉 `McpRouter::dispatch` 里的 `record_usage` 调用或让 `record_usage` 空转 ⇒ 两条用例变红。

## 25. M12 B4 列级脱敏（2026-10-29 冻结）

> 依据 `docs/dev-plan-v4.md` §4 B4。目标：PII 列在**返回给调用方之前**被掩码，且策略按租户 / 数据源隔离。**本批只做后端 + API**（无前端页面，见 §25.5）。

### 25.1 存储

迁移 `014_column_masks.sql`：

```sql
CREATE TABLE column_masks (
    tenant_id     TEXT NOT NULL,
    datasource_id TEXT NOT NULL,
    column_name   TEXT NOT NULL,      -- 小写规范化（比对不区分大小写）
    strategy      TEXT NOT NULL CHECK (strategy IN ('full','partial','null')),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, datasource_id, column_name)
);
```

**按列名匹配**（不是「表.列」）：结果集里的 `columns` 只带列名，别名 / JOIN / 子查询下拿不到可靠的表归属。**这是有意的粗粒度**，代价是「同名但不同表」的列一起被掩码——宁可多掩，不漏掩。

### 25.2 策略语义

| strategy | 字符串 | 数字 / 布尔 / null |
|---|---|---|
| `full` | `"***"` | `"***"`（JSON 字符串） |
| `partial` | 长度 > 8 保留前 2 + 后 2，中间等长替换为 `*`；否则 `"***"` | `"***"` |
| `null` | JSON `null` | JSON `null` |

- 已是 `null` 的值保持 `null`（不把缺失变成 `"***"`）。
- 掩码后**不改列名、不改行数、不改截断标志**。

### 25.3 管理 API

- `GET /api/v1/datasources/{id}/column-masks`：权限 **`datasource:read`**，返回 `{items:[{column, strategy}]}`（按列名升序）。
- `PUT /api/v1/datasources/{id}/column-masks`：权限 **`datasource:write`**，body `{masks:[{column, strategy}]}`，**整体替换**该数据源的掩码集合（空数组 = 清空）；列名去空白后非空、不区分大小写去重（后者 400）；未知策略 400。
- 数据源不存在 / 跨租户 ⇒ **404**（不泄露存在性）。
- 写入成功后**立即**刷新生效（下一次工具调用即掩码），无缓存等待。

### 25.4 执行点

- 掩码在 **MCP 路由分发之后、返回之前**统一执行（`platform-gateway::McpRouter::dispatch`），因此 **MCP 端口与 REST 镜像**（`/api/v1/mcp/tools/{name}/call`）自动同口径。
- 只处理同时含 `columns`（字符串数组）与 `rows`（数组的数组）的 JSON 对象；写工具的 `statements[].rows` 同形状，一并覆盖。
- 取数顺序：先按 `(tenant, datasource)` 读策略（每次调用一次主键前缀查询，与 §23 的身份复核同量级），再掩码。
- **不**改写 SQL、**不**影响 `tools/list`、**不**改变审计写入的原始 `arguments`。

### 25.5 非目标（本批）

- ~~前端管理页面~~：**已补齐（2026-10-29）**——数据源列表「列脱敏」抽屉（添加 / 删除 / 选策略 / 整体保存），e2e `19-column-masks.spec.ts`。
- 按表 / 按角色的细粒度策略；正则 / 哈希 / 假名化策略。**跨数据源的策略集与绑定自 2026-11-06 起纳入范围，见 §37**。
- 审计行里记录「本次掩了哪些列」（需要审计 schema 变更，另立批次）。
- 出站 CSV 导出（`/audit/logs/export`）**不**经过掩码——审计是按权限保护的原始记录，见 §19.4。

### 25.6 兼容性

- 纯加法：新表 + 新端点；无数据源 / 无掩码时行为与之前逐字节一致（空集合 = 不掩码）。
- 无缓存：写后立即生效，多副本天然一致（同一张表）。

### 25.7 验收与反向用例

- `apply_masks_masks_full_partial_and_null`（纯函数）：三种策略 × 字符串 / 数字 / null 的边界（含短串、长度 8/9 的边界）。
- `dispatch_masks_rows_by_column_name`：用返回 `{columns, rows}` 的桩后端 + 静态策略，断言分发结果被掩码、列名与行数不变。
- `column_mask_api_replaces_and_lists`（真 PG）：PUT 两条 → GET 两条（升序）→ PUT 空数组 → GET 为空。
- `column_mask_api_is_tenant_scoped`（真 PG）：另一租户的数据源 ⇒ 404。**反向**：去掉租户条件 ⇒ 该用例变红。
- `column_mask_rejects_unknown_strategy`：非法策略 ⇒ 400。
- 反向：去掉 `dispatch` 里的掩码调用 ⇒ `dispatch_masks_rows_by_column_name` 变红。

### 25.8 策略试算（2026-10-29 冻结，B4 补口）

`POST /api/v1/datasources/{id}/column-masks/preview`

- 权限 **`datasource:read`**；数据源不存在或跨租户 ⇒ **404**（同 §25.3，不做存在性探针）。
- 请求体：

```json
{ "column": "email", "value": "alice@example.com", "strategy": "partial" }
```

| 字段 | 必填 | 语义 |
|---|---|---|
| `column` | 是 | 列名，按 §25.2 的**大小写不敏感**比较；空串 / 纯空白 ⇒ 400 |
| `value` | 是 | 待试算的样例值，**≤ 256 字符**，超长 ⇒ 400（防把大字段塞进预览） |
| `strategy` | 否 | `full` / `partial` / `null`（§25.2 三值）；其他值 ⇒ 400 |

- `strategy` **省略** ⇒ 用该列在本数据源**已保存**的策略；该列没有掩码 ⇒ **400**（不是空结果——没有策略就没有「效果」可言）。
- 响应 `data`：`{ "column": "email", "strategy": "partial", "masked": "al*************om" }`。

语义：

- `masked` 与**调用出口完全一致**：直接调用 `platform_gateway::masking::mask_value`，不复制一套规则。试算与真实返回不一致，比没有试算更糟。
- `strategy = null`，或 `value` 为空串以外的空值（当前 JSON 里 `null` 不通过 `value` 传入，见 §25.2 的 `null` 语义）⇒ `masked = null`。
- **纯函数**：不连接数据源、不查表、不写任何状态、**不写审计**（它是查询，不是调用）。
- 用途：抽屉里在**保存之前**试算尚未落库的策略，因此 `strategy` 必须能显式传入。

验收与反向用例：

- `preview_uses_saved_strategy`（真 PG）：保存 `email=partial` → `POST preview {column:"email", value:"alice@example.com"}` ⇒ `masked = "al*************om"`、`strategy="partial"`。
- `preview_accepts_unsaved_strategy`（真 PG）：保存的是 `partial`，请求显式带 `strategy:"full"` ⇒ `masked = "***"`（证明不需要先保存）。
- `preview_rejects_column_without_mask`：未配置的列且不带 `strategy` ⇒ 400。
- `preview_is_tenant_scoped`：他租户的数据源 ⇒ 404。**反向**：去掉 `owned_source` ⇒ 变红。
- `preview_rejects_overlong_value`：257 字符 ⇒ 400。
- 反向：把 `mask_value` 换成原值直出 ⇒ 第一条变红（试算与出口脱钩就会被这条挡住）。

## 26. M12 C1 备份与恢复（2026-10-29 冻结）

> 依据 `docs/dev-plan-v4.md` §4 C1 / §9 待决策 4。**决策：本批只做「本地目录」目标**（卷 / 挂载路径），S3 / 对象存储留给编排层（`aws s3 cp` / `rclone`），不引入 SDK 依赖。PITR / WAL 归档明确不做。

### 26.1 CLI

```bash
platform-cli db backup  --out <DIR>                     # 目录不存在则创建
platform-cli db restore --from <FILE> --force           # 缺 --force 拒绝执行
```

- 数据库地址仍取 `DATABASE_URL`（与其它子命令一致）；**URL 不打印、不进 `ps` 参数**（通过 `PGDATABASE` 环境变量传给客户端）。
- 退出码：`0` 成功；`1` 客户端缺失 / 命令失败 / 文件损坏；`2` 用法拒绝（restore 缺 `--force`、`--from` 不存在）。
- 二进制解析顺序：`PLATFORM_PG_DUMP` / `PLATFORM_PG_RESTORE` 环境变量 → `PATH` 上的 `pg_dump` / `pg_restore`。**客户端主版本必须等于服务端主版本**（实测：PG17 的 `pg_restore` 会向 PG16 发 `SET transaction_timeout`，直接报错；PG17 的 `pg_dump` 产出的归档同样带 17 的头部）。

### 26.2 产物

- 格式：`pg_dump --format=custom --no-owner --no-privileges`，文件名 `backup-<UTC时间戳>.dump`。
- 同目录写 `MANIFEST.txt`：`created_at / file / bytes / sha256 / tool`（纯文本 `key: value`，方便人工与脚本读）。
- 备份失败不留下半成品：先写临时文件，成功后原子改名；失败删除临时文件并返回 `1`。

### 26.3 恢复语义

- `pg_restore --clean --if-exists --no-owner --no-privileges --exit-on-error`：覆盖同名对象，**非空库也会被就地覆盖**——所以必须显式 `--force`。
- 恢复前**不**自动备份；runbook 要求先备份再恢复（见 §26.5）。
- 恢复不校验 manifest 的 sha256（手工可校验）；只拒绝**空文件 / 不存在**（`2` 与 `1` 区分：前者是用法错，后者是文件有问题）。

### 26.4 镜像

- `deploy/Dockerfile.allinone` 的运行阶段新增 **`postgresql-client-16`**：trixie 主仓只有 17，故从 `apt.postgresql.org`（`trixie-pgdg`，GPG 校验）安装，版本与服务端对齐。
- 代价：镜像体积与 trivy 扫描面增加；`image-build-ci` 与发布侧 `trivy image` 仍是门禁，新增的可修复 HIGH/CRITICAL 会直接拦发布。
- dev 镜像（`deploy/Dockerfile.dev`）同样补 `postgresql-client-16`，便于本地演练。

### 26.5 runbook

`docs/backup-restore.md`：前置检查（磁盘 / 版本 / 权限）、备份步骤、恢复演练步骤（**先备份、再恢复到临时库验证、最后切主库**）、校验清单、已知限制（无 PITR、无 S3、恢复期间需停写）。

### 26.6 非目标

- 定时备份（交给 cron / CronJob 调用 CLI）；S3 / 对象存储直传；PITR / WAL 归档；跨版本恢复保证（只保证同主版本）。

### 26.7 验收与反向用例

- `restore_requires_force`（纯函数 / 参数层）：缺 `--force` ⇒ 退出码 2 且**不**调用 `pg_restore`。
- `backup_writes_manifest_with_checksum`：真实 `pg_dump` 跑到临时目录 ⇒ 产出 `.dump` + `MANIFEST.txt`，`bytes` 与文件大小一致、`sha256` 与本地重算一致。
- `restore_round_trip`：备份 A 库 → 恢复到空库 B → B 中表结构与样例行与 A 一致。
- 反向：把 `--force` 判定改成恒真 ⇒ `restore_requires_force` 变红。

## 27. M12 E2 权限试算（2026-10-29 冻结；切片 1）

> 依据 `docs/dev-plan-v4.md` §4 E2。**本节只做「某用户能做什么」的只读试算**，仍严格限调用者本租户；跨租户治理按 **§29（只读计数汇总）** 与 **§30（限时只读支持访问）** 另立契约，P0-1 的租户硬边界不因任何一批放宽。

### 27.1 端点

`GET /api/v1/users/{id}/permissions`：权限 **`user:manage`**，仅本租户（跨租户 / 不存在 ⇒ **404**，不泄露存在性）。

响应（`data`）：

```json
{
  "user_id": "u-1",
  "tenant_id": "default",
  "role": "operator",
  "operations": ["datasource:read", "tool:call", "audit:read"],
  "tools": ["prod-pg_list_tables", "prod-pg_execute_query"]
}
```

- `operations`：§11 的**实际生效**结果（穷举 `Permission::ALL`，含 `role_grants` 的显式 allow/deny 与作用域），按 §11.1 的稳定 wire 名输出，顺序固定为 `Permission::ALL`。
- `tools`：以该用户身份调用 `tools/list` 得到的结果（含 §10 策略的 enabled 过滤与租户归属判定），按名称升序。
- **只读**：不签发令牌、不写入任何状态、不触发审计（它不是「调用」，是查询）。

### 27.2 语义与边界

- 试算用的主体 = `(tenant_id, user_id, role)`，`datasource_ids` 取空（用户没有该属性；数据源 allow-list 只存在于 API Key，见 §18.2）。
- 结果必须与「该用户真拿令牌调用」一致：operations 走同一个 `GrantStore` 规则，tools 走同一个 `McpRouter::list_tools`。
- **不**新增跨租户能力：调用者只能是本租户 admin；被查看用户必须属于调用者租户。
- 不回显用户的密码哈希、API Key 或任何凭证。

### 27.3 兼容性

纯新增端点；无迁移、无既有响应变化、不改授权矩阵。

### 27.4 验收与反向用例

- `permission_preview_reflects_role_matrix`（真 PG）：viewer 的 operations 含 `datasource:read` / `tool:call`，不含 `settings:manage` / `tenant:manage`。
- `permission_preview_honours_role_grants`（真 PG）：给 viewer 显式 allow `settings:manage` ⇒ 出现；清空授权 ⇒ 消失。
- `permission_preview_is_tenant_scoped`（真 PG）：他租户用户 ⇒ 404。
- 反向：把试算主体换成**调用者**上下文 ⇒ 第一条用例变红（admin 的权限被算到 viewer 头上）；去掉租户判定 ⇒ 第三条变红。

## 28. E1a 审计回放（2026-10-29 冻结）

> 依据 `docs/dev-plan-v4.md` §4 E1 与已定稿的 `docs/e1-replay-design.md §8`。本批只落 **E1a**：确定性种子 + `replay run` + 3 条只读用例 + CI 门禁。`replay capture`（审计筛选）留 E1b。

### 28.1 CLI

```bash
platform-cli replay seed  --out <DIR>
platform-cli replay run   --file <FIXTURE> [--datasets <PATH>] [--base-url <URL>] [--json]
```

- `seed`：在 `<DIR>/demo.sqlite` 建确定性种子库（固定表 + 固定行，无时间戳 / 随机值）；文件已存在则先删除重建。dataset 标识固定为 `sqlite-seed-v1`（写在代码里）。
- `run`：`--base-url` 缺省 `http://127.0.0.1:3000`；`--datasets` 缺省取 fixture **同目录**的 `datasets.json`。
- 凭证只从环境变量读：`PLATFORM_REPLAY_USERNAME` / `PLATFORM_REPLAY_PASSWORD`，**不进 argv、不落盘、不打印**；登录令牌只在内存中使用。

### 28.2 `datasets.json`

```json
{
  "datasets": [
    {
      "id": "sqlite-seed-v1",
      "generator": "sqlite",
      "datasources": ["demo_sqlite"],
      "roles": ["admin", "viewer"]
    }
  ]
}
```

- 这是唯一的**别名白名单**：fixture 的 `datasource` 必须是某条目 `datasources` 里的值，否则 `run` 拒绝执行（退出码 2）。
- `generator` 目前只接受 `sqlite`（对应 `replay seed`）；其他值报「数据集生成器不支持」。
- `roles` 是允许的回放角色白名单；fixture 的 `role` 不在其中即拒绝。

### 28.3 fixture

```json
{
  "version": 1,
  "dataset": "sqlite-seed-v1",
  "tenant": "default",
  "role": "admin",
  "cases": [
    {
      "id": "customers-by-id",
      "tool": "demo_sqlite_execute_query",
      "datasource": "demo_sqlite",
      "params": { "sql": "SELECT id, email FROM customers ORDER BY id", "limit": 10 },
      "expectations": {
        "mode": "captured",
        "status": "ok",
        "error_code": null,
        "columns": ["id", "email"],
        "row_count": 3,
        "first_row_hash": "sha256:....",
        "stable_order": true
      }
    }
  ]
}
```

- `version` 目前只接受 `1`。
- `mode`：`captured`（全部维度比对）或 `audit-only`（只比 `status` / `error_code` / `row_count`，`columns` 与 `first_row_hash` 可缺省）。
- `stable_order`：`true` 时按原始首行算哈希；`false` 时先把整批行按 JSON 文本排序再取首行，消除行序噪声。
- **只接受表格型结果**（`data = {columns: [str], rows: [[...]]}`）：E1a 可回放的工具只有 `execute_query` 与 `sample_data`。`list_tables` / `describe_table` / `search_schema` / `list_schemas` 返回数组或对象（无 `rows`），一律按用法错误拒绝（退出码 2），留 E1b 引入 `payload_shape` 后再扩展。

### 28.4 判定与退出码

| 维度 | 参与比对 | 说明 |
|---|---|---|
| `status` | ✅ | `ok` / `denied`（403）/ `error`（其他非 0 code） |
| `error_code` | ✅ | 信封里的 `code`（成功为 `0`） |
| `columns` | ✅ | 小写归一后**按集合**比较（列序变化不算回归） |
| `row_count` | ✅ | `rows` 数组长度精确相等 |
| `first_row_hash` | ✅ | 首行 JSON 的 sha256 |
| `duration_ms` / `message` 文本 | ❌ | 只进报告，不参与判定 |

```
退出码 0  = 全部 PASS
退出码 1  = 至少一条 FAIL
退出码 2  = 环境 / 用法错误：dataset 未知或生成器不支持、datasource 别名未登记、
            role 不在白名单、登录失败、登录返回的 role/tenant 与 fixture 不一致、
            fixture 含写工具（SKIP(unsafe)）、fixture/JSON 解析失败
```

**没有静默跳过这条路**：任一 `SKIP` 都按退出码 2 处理（fixture 里出现写工具本身就是 fixture 的错）。

### 28.5 边界

- 只回放只读且返回表格结果的工具（`execute_query` / `sample_data`）；`execute_statement` 直接 `SKIP(unsafe)` 并退出 2，目录类工具按用法错误拒绝。
- 只接受 `datasets.json` 里登记的别名 ⇒ 生产数据源进不了 fixture（设计稿 §8 决策 2）。
- 走 HTTP 走真实链路（登录 → 治理 → 工具 → 掩码 → 结果），不直连数据库。
- 串行执行（`--parallel` 不提供）：回放要可复现。
- 回放会写审计行；用独立账号（如 `replay`）便于筛选。

### 28.6 CI

`backend-ci` 新增 `replay` stage（在 `db-tests` 之后，独立 PG 容器，`image: $BACKEND_CACHE_IMAGE`）：

- `ifModify` 增加 `fixtures/**`（只改 fixture 的 PR 也要跑）。
- 流程：起 PG16 → `db migrate` → `replay seed` → `datasource add`（`demo_sqlite` → 种子文件）→ 建回放账号 → 起 `platform-server` → `replay run`。
- `timeout: 6m`；**阻断合并**（失败不降级为告警）。

### 28.7 验收与反向用例

- `seed_is_deterministic`（单测）：两次 `seed` 到不同目录，同样的查询得到同样的行与哈希。
- `unordered_cases_hash_sorted_rows`（单测）：`stable_order=false` 时同一批行换序不改变首行哈希；`true` 时换序即变。
- `row_count_and_hash_diffs_are_failures`（单测）：构造 expected/actual，非零 diff 必须落在对应维度上。
- `unregistered_datasource_is_rejected`（单测）：fixture 的别名不在白名单 ⇒ 退出码 2，且**不发生任何 HTTP 调用**。反向：去掉白名单判定 ⇒ 变红。
- `unsafe_and_unknown_tools_are_classified`（单测）：`execute_statement` ⇒ `Unsafe`；`execute_query` ⇒ `ReadOnly`；`list_tables`（非表格）与未知工具 ⇒ 用法错误。
- `unsafe_tool_is_skipped_with_exit_2`（单测）：fixture 含 `execute_statement` ⇒ `SKIP(unsafe)` + 退出码 2。
- `replay_run_passes_on_seeded_dataset`（backend-ci `replay` stage）：3 条用例全 PASS，退出码 0。
- 反向（stage 内手验一次并记录在 progress）：给 `demo_sqlite` 的 `email` 列加 `full` 掩码 ⇒ `first_row_hash` 变化 ⇒ 该用例 FAIL、退出码 1。
### 28.8 `replay capture`（E1b，2026-10-29 冻结）

把**真实调用**固化成 fixture：从审计日志挑候选，逐条重放补齐期望。

```bash
platform-cli replay capture --out <FILE> --datasource <ALIAS> \
  [--tenant T] [--since <DUR>] [--limit N] [--role R] \
  [--datasets P] [--base-url U] [--audit-only] [--force]
```

| 参数 | 语义 |
|---|---|
| `--out` | 输出 fixture 路径；已存在时**必须** `--force`（不覆盖人工维护的 fixture） |
| `--datasource` | **必填**，数据源别名；必须已在 `datasets.json` 白名单里，否则 exit 2 |
| `--tenant` | 缺省 `default` |
| `--since` | 时间窗，支持 `30m` / `24h` / `7d`，缺省 `24h` |
| `--limit` | 最多输出多少条，缺省 20，上限 200 |
| `--role` | fixture 里写的角色；缺省取登录返回的角色 |
| `--audit-only` | 不重放，直接用审计行生成 `mode=audit-only` 用例 |

**筛选与去重**

- 只取 `tenant_id` + `datasource_id` 匹配、`created_at >= now - since` 的审计行。
- 只保留可回放工具（`execute_query` / `sample_data`）；`execute_statement` 与其他目录工具**跳过并计数**，不出现在 fixture 里。
- 按 `(tool_name, params)` 去重，保留**最新**一条；输出按 `created_at` 升序（fixture 稳定、可 diff）。

**捕获与回退**

- 正常：逐条走 HTTP 重放，写 `mode=captured` 的完整期望（`status` / `error_code` / `columns` / `row_count` / `first_row_hash`）。
- `stable_order`：`execute_query` 且 SQL 含 `ORDER BY`（大小写不敏感）⇒ `true`；其余（含 `sample_data`）⇒ `false`。
- 回退：某条重放失败（HTTP / 环境错误）时，改写成 `mode=audit-only`——`status` 与 `row_count` 取自审计行，`columns` / `first_row_hash` 留空；摘要里列出回退条数。

**退出码**：`0` 成功（含跳过 / 回退）；`2` 用法或环境错误（别名未登记、since 非法、输出已存在且无 `--force`、登录失败、**窗口内没有可回放调用**——空 fixture 会被 `replay run` 空转为绿，因此按错误处理）。

**安全**：只写白名单别名下的用例；`params` 原样保存 —— 因此捕获必须在受控环境（种子库 / 专用租户）里做，生产数据源的别名根本进不了 `datasets.json`。

**验收与反向用例**

- `capture_derives_stable_order_from_sql`（单测）：`ORDER BY` ⇒ true；无 `ORDER BY` ⇒ false；`sample_data` ⇒ false。
- `capture_dedupes_and_keeps_newest`（单测）：同 `(tool, params)` 多条审计行 ⇒ 只留最新。
- `capture_skips_unsafe_tools`（单测）：`execute_statement` 行被跳过且计数，不进入 fixture。
- `capture_requires_registered_alias`（单测）：别名不在白名单 ⇒ exit 2，且不查询审计。
- `capture_falls_back_to_audit_only`（单测）：重放失败 ⇒ 该条 `mode=audit-only`、`row_count` 取自审计行。
- 反向：去掉白名单判定 ⇒ 第四条变红；去掉去重 ⇒ 第二条变红。
- 端到端（人工，记录在 progress）：真 server 上跑 3 次工具调用 → `replay capture` 生成 fixture → `replay run` 直接 3/3 PASS。

## 29. M12 E2 切片 2 跨租户治理视图（2026-10-29 冻结）

> 依据 `docs/e2-slice2-decision.md`（D1–D4 已拍板）。这是管理面**唯一**的跨租户读取面，只返回各租户的**计数**：不含任何租户内资源、配置、凭证或查询结果。数据面（P0-1，§18.1）不受影响。

### 29.1 端点

`GET /api/v1/platform/tenants/overview?days=<1..=90>&page=&page_size=`

- 权限：**平台运维护栏**，与 §5.4 同一判定 —— `authorize(TenantManage)` **且** 调用者 `ctx.tenant_id == default_tenant`（`platform-admin/src/handlers/tenants.rs` 的 `authorize_operator`）。未认证 ⇒ 401；非默认租户（含其 admin）⇒ **403**。
- 被 `role_grants` 显式授予 `tenant:manage` 的**默认租户**非 admin 也可读——与「可删租户」同级，属已接受的取舍。
- 命名空间规则：`/api/v1/platform/*` 只放平台级**只读**能力，写操作一律不进该命名空间。

### 29.2 响应

```json
{
  "days": 7,
  "from": "2026-10-23",
  "to": "2026-10-29",
  "items": [
    {
      "tenant_id": "default",
      "name": "Default",
      "created_at": "2026-10-01T00:00:00Z",
      "datasources": 3,
      "users": 5,
      "api_keys": 2,
      "mcp_targets": 1,
      "usage": { "calls": 120 },
      "last_admin_change_at": "2026-10-29T08:00:00Z"
    }
  ],
  "total": 1,
  "page": 1,
  "page_size": 20
}
```

- **字段白名单固定为以上 9 项**（外加分页四件套）。新增字段必须同批改本节与 §29.6 的键集用例，否则用例变红。
- `items` 按 `tenant_id ASC`（主键，稳定）；分页按 §2。
- `usage.calls` 口径同 §24.2：唯一来源 `tool_usage_daily`，**只计成功进入治理层的调用**；限流 / 被拒 / 404 不计。
- `days` 缺省 7；非整数或不在 `1..=90` ⇒ **400**。`from` / `to` 为 UTC 日期（含两端），`to` = 今天。
- 无数据 ⇒ `items = []`、`total = 0`（不是 404）。
- `last_admin_change_at`：该租户 `admin_changes` 最新一行的 `created_at`；无记录 ⇒ `null`。

### 29.3 边界与非目标

- **不返回**：数据源 id / 名称 / 类型 / 状态、用户名 / 角色、API Key、联邦目标地址、审计明细、任何查询结果。
- **不做** `?tenant=` 覆写：既有端点仍严格按 `ctx.tenant_id` 取数（§18.1）。
- 不放宽数据面；不做跨租户写（租户 CRUD 仍走 §5.4）。
- 排障级明细读取（support-access：限时 + 只读 + 双人复核）**不在本切片**，另行决策。

### 29.4 审计

每次**成功**读取写一行 `admin_changes`：

- `action = platform.tenant_overview`、`target = NULL`、`reversible = false`、`after = {"days": n, "scope": "all"}`；
- `tenant_id` = 调用者租户（`default`），`actor_user_id` / `actor_role` 取请求上下文；
- 写入 best-effort：失败只 `tracing::warn!`，**不把成功读取变成 5xx**（与 §22.5 同口径）。

因此读记录会出现在 `GET /api/v1/admin-changes` 中；`reversible=false` 让 `POST /admin-changes/{id}/rollback` 返回 **400**（§22.4 既有行为，不新增分支）。

### 29.5 兼容性

纯新增端点与响应类型：无迁移、无表结构变更、无既有响应变化、不改 §11 授权矩阵、不新增权限点（§21 词表维持 9 个）。

§18.1 本次只做**措辞收紧**（「管理面可以看所有租户」→ 明确列出两处例外），语义与实现行为不变，无接口影响。

### 29.6 验收与反向用例

- `overview_counts_each_tenant`（真 PG）：3 个租户各造数据源 / 用户 / 密钥 / 用量 / 变更行 ⇒ 计数、`usage.calls`、`last_admin_change_at` 均正确。
- `overview_requires_default_tenant`：非默认租户 admin ⇒ 403。**反向**：把守卫换成 `state.authorize(ctx, TenantManage)` ⇒ 用例变红。
- `overview_is_audited`：调用后存在 `platform.tenant_overview` 行，`reversible=false` 且回滚 400。**反向**：删掉 `record_change` ⇒ 用例变红。
- `overview_exposes_only_allowlisted_fields`：`items[0]` 的键集恰为 9 项。**反向**：加任何明细字段 ⇒ 用例变红。
- `overview_usage_matches_tool_usage_daily`：窗口外与被拒调用不计入 `usage.calls`。**反向**：改读 `audit_logs` ⇒ 用例变红。
- `overview_rejects_out_of_range_days`：`days=0` / `days=91` ⇒ 400。
- 回归：§18.1 的双租户数据面用例保持绿（本切片未碰数据面）。

## 30. M12 E2 支持访问：限时只读跨租户排障（2026-10-29 冻结）

> 依据 `docs/support-access-decision.md`（D1–D5 已拍板）。这是管理面**第二个**跨租户能力：只读、限时、有理由、可秒级吊销，且**对数据面完全无效**（MCP 端口 3001 不认这个头）。

### 30.1 存储

迁移 `015_support_sessions.sql`：

```sql
CREATE TABLE support_sessions (
    id             TEXT PRIMARY KEY,
    actor_user_id  TEXT NOT NULL,
    actor_tenant   TEXT NOT NULL,
    target_tenant  TEXT NOT NULL,
    reason         TEXT NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at     TIMESTAMPTZ NOT NULL,
    revoked_at     TIMESTAMPTZ
);
CREATE INDEX idx_support_sessions_actor ON support_sessions(actor_user_id, created_at DESC);
```

有效 = `revoked_at IS NULL AND expires_at > NOW()`。过期不删行（审计对象），也不需要定时任务。

### 30.2 端点

全部要求 `authorize_operator`（`tenant:manage` + 调用者租户 == `default`，§5.4 / §29.1 同一守卫）。

**`POST /api/v1/platform/support-sessions`**

```json
{ "tenant_id": "acme", "reason": "排查 acme 的生产库查询超时", "ttl_secs": 900 }
```

- `tenant_id`：目标租户，必须存在 ⇒ 否则 **400**（租户清单对 operator 可见，不构成存在性探针）。
- `reason`：必填，去空白后 **≥ 8 字符**，≤ 200 字符 ⇒ 否则 **400**。
- `ttl_secs`：选填，缺省 **900**，范围 `60..=3600` ⇒ 越界 **400**。
- 响应 `data`：`{ "id": "...", "target_tenant": "acme", "reason": "...", "expires_at": "...", "ttl_secs": 900 }`。

**`GET /api/v1/platform/support-sessions`** — 列出调用者**本人**未过期未吊销的会话（前端刷新后恢复横幅）。

**`DELETE /api/v1/platform/support-sessions/{id}`** — 吊销。仅限本人会话；不存在 / 已吊销 / 非本人 ⇒ **404**（不区分，避免探测）。成功 **204**，重复调用 404。

> 吊销请求**不带** `X-Support-Session` 头：不带头的请求保持原语义，`ctx.tenant_id` 仍是 `default`，operator 判定自然通过。

### 30.3 请求语义

- 头：`X-Support-Session: <id>`。
- 校验顺序（任一失败 ⇒ **403**，消息统一为「support session is not valid」，不区分不存在 / 过期 / 吊销）：
  1. JWT 已通过常规认证；
  2. 会话存在；
  3. `actor_user_id` == 当前用户（会话与用户绑定，id 泄漏也冒用不了）；
  4. `actor_tenant` == 当前 `ctx.tenant_id`；
  5. 未吊销、未过期。
- 通过后：`ctx.tenant_id` := `target_tenant`，`ctx.role` := `viewer`（只读最小角色），其余不变。
- **不带该头的请求行为完全不变**；支持会话因此只影响「带着它发出的请求」。

### 30.4 只读边界

- 带会话的请求若 `method != GET` ⇒ **403**，消息明确为只读（不是权限不足）。
- 覆盖 `/api/v1/mcp/*` 的 POST（工具调用镜像）——它们会触达数据面，按同一条规则挡掉。
- MCP 端口 **3001 不读取该头**：支持会话对数据面没有任何效力。
- 支持会话下不能再开新会话：`/platform/*` 需要 `ctx.tenant_id == default`，此时已是目标租户 ⇒ 403（自然结果，不需要额外分支）。

### 30.5 审计

- 开：`admin_changes` 一行，`action = support.open`、`target = <目标租户>`、`after = {target_tenant, reason, ttl_secs}`、`reversible = false`、`tenant_id = default`（操作者租户）。
- 关：`action = support.close`、`target = <目标租户>`、`after = {revoked: true}`、`reversible = false`。
- 逐请求**不写库**：`tracing::info!` 记 `support access`（会话 id、目标租户、路径、方法）；理由见决策单 §3 D5。

### 30.6 兼容性

- 新增一张表 + 三个端点；**不改**任何既有端点的语义（不带头就与今天完全一致）。
- 不新增权限点（§21 词表仍 9 个）；不改 §11 授权矩阵。
- 数据面（§18.1）不受影响：本能力只作用于管理面 REST，MCP 端口与 `/api/v1/mcp/*` 的读取都是目标租户自身的元数据。

### 30.7 验收与反向用例

- `support_session_scopes_reads`（真 PG）：B 租户建数据源，default admin 用会话读 `GET /datasources` ⇒ 只看到 B 的；不带会话 ⇒ 看不到。**反向**：去掉中间件的 `ctx` 覆写 ⇒ 变红。
- `support_session_blocks_writes`（真 PG）：带会话 `POST /datasources` ⇒ 403。**反向**：去掉非 GET 拦截 ⇒ 变红（200）。
- `expired_session_is_rejected`：把 `expires_at` 改到过去 ⇒ 403。**反向**：去掉过期判定 ⇒ 变红。
- `revoked_session_is_rejected`：`DELETE` 后同一 id ⇒ 403。
- `session_is_bound_to_actor`：另一用户的 JWT + 同一会话 id ⇒ 403。
- `open_requires_reason`：`reason` 空 / 7 字符 ⇒ 400。**反向**：去掉长度校验 ⇒ 变红。
- `open_is_operator_only`：非 default 租户 admin ⇒ 403。
- `open_and_close_are_audited`：开 / 关各留一行 `support.open` / `support.close`，`reversible=false`。
- `support_ttl_bounds`：`ttl_secs` 59 / 3601 ⇒ 400，60 / 3600 ⇒ 200。

## 31. M11 C3 自检端点与探针分离（2026-10-29 冻结）

> 起因：`GET /api/v1/health` 恒返 `{"status":"ok"}`，而 k8s 的 **readiness 与 liveness 都指向它**（`deploy/k8s/deployment.yaml:139/147`）——数据库、主密钥、归档目录全挂，Pod 依然是 Ready，流量继续打进来。

### 31.1 端点

`GET /api/v1/system/check`

- **未认证**：k8s 探针与负载均衡器无法携带 JWT。返回值只含布尔与短原因，不含任何业务数据（见 §31.3 的禁止项）。
- 只读：不写业务状态；唯一副作用是 `archive_dir` 检查时创建/删除一个探测文件。

响应（200 与 503 同形状）：

```json
{
  "code": 0,
  "data": {
    "status": "ok",
    "checks": [
      { "name": "database", "ok": true },
      { "name": "schema", "ok": true, "detail": "applied=15 pending=0 unexpected=0" },
      { "name": "master_key", "ok": true },
      { "name": "archive_dir", "ok": true, "detail": "not configured" },
      { "name": "pools", "ok": true, "detail": "3" }
    ]
  },
  "message": "ok"
}
```

降级时：HTTP **503**、`status = "degraded"`、`code = 503`、`message = "degraded"`，`checks` 里失败项的 `detail` 给出短原因。

### 31.2 检查项（**顺序与 name 固定**）

| name | 判定 | detail |
|---|---|---|
| `database` | `SELECT 1` 成功 | 失败时短暂原因（连接/认证/超时） |
| `schema` | 未应用迁移为空 **且** 库不比二进制新 | `applied=N pending=N unexpected=N` |
| `master_key` | 用主密钥加密再解密一个探针字符串且往返一致 | 失败时 `decrypt failed` 之类 |
| `archive_dir` | 已配置 ⇒ 目录可创建且可写；未配置 ⇒ 视为通过 | `not configured` / 失败原因 |
| `pools` | 恒通过（信息项） | 当前活跃数据源池数量 |
| `leader` | 见 §35.3：`role=data` 时为**判定项**（未持数据面锁 ⇒ 失败），其余角色为信息项 | `role=all` / `standby` / `leader` |

- `leader` 为 **2026-10-30 增补**（§35，P2 实现）；追加在末尾，既有项顺序不变。
- `pools` **不参与**健康判定：某个上游数据库挂了不代表本服务不该接流量，它有自己的数据源健康视图。
- 每一项独立 **2 秒超时**，超时按失败计（`detail = "timeout"`）。

### 31.3 安全

`detail` 只能是短原因：**禁止**出现 DSN、用户名密码、主密钥、SQL 文本、堆栈或任何租户数据。端点无鉴权，等价于公开，必须按公开对待。

### 31.4 探针分离

- `GET /api/v1/health` **语义不变**：liveness，进程活着就 200。
- **readiness 改指 `/api/v1/system/check`**：`deploy/k8s/deployment.yaml` 与 `deploy/helm/dataaigateway/templates/deployment.yaml`。liveness 仍指 `/health`。

这样 DB 抖动只会把 Pod 摘出 Service（不接流量、不重启），进程真的卡死才被 liveness 重启。

### 31.5 兼容性

纯新增端点；`/health` 行为不变；只改部署清单的探针路径，无数据、无迁移、无鉴权矩阵变化。

**2026-10-30 增补**：`checks` 末尾新增 `leader` 项（§35.3）。`status` 取值与 HTTP 码不变；老消费者忽略未知 `name` 即可，解析按 `name` 取值而非下标。

### 31.6 验收与反向用例

- `system_check_reports_ok`（真 PG16 + 真二进制）：五项全 `ok`、HTTP **200**、`status=ok`。
- `system_check_reports_degraded`（真 PG16 + 真二进制）：`audit.archive_dir` 指向不可写路径 ⇒ HTTP **503**、`status=degraded`、`archive_dir.ok=false`，**其余项仍为 ok**（证明是逐项判定而不是整体短路）。
- `system_check_does_not_leak_secrets`：响应文本不含 DSN 片段、主密钥 base64、`SELECT` 等 SQL 关键字。
- **反向**：把「任一失败 ⇒ 503」改成恒 200 ⇒ 第二条变红。

## 32. M11 B3 语句超时口径（2026-10-29 冻结）

> 复核结论：**PostgreSQL 半边已落地**（事务内 `SET LOCAL statement_timeout`）；**MySQL 用的是派生表 + `MAX_EXECUTION_TIME` 提示**；SQLite 没有任何语句级超时。本节不改机制，只修一处会让超时失效的兜底。

### 32.1 各方言口径（冻结）

| 方言 | 机制 | 作用域 |
|---|---|---|
| PostgreSQL | 事务内 `SET LOCAL statement_timeout = <ms>`（只读再加 `SET TRANSACTION READ ONLY`） | 单条语句 |
| MySQL | `SELECT /*+ MAX_EXECUTION_TIME(<ms>) */ * FROM (<sql>) AS _guarded` | 单条语句 |
| SQLite | **没有**语句级超时（sqlx 未暴露 `sqlite3_interrupt`），只有调用方外层 deadline | — |

超时值取 `DataSourceSpec.statement_timeout_secs`（缺省 15，最小按 1 计）。

### 32.2 MySQL 兜底规则（本次修正）

- 只有 **SELECT / WITH** 会被包进派生表；其余语句（`SHOW` / `DESCRIBE` / `EXPLAIN` …）**原样执行**，依赖外层 deadline。
- 包装后的语句**失败即失败**，不得再原样重跑：`MAX_EXECUTION_TIME` 触发时 MySQL 返回 **3024**，旧实现把这条错误当成「语句不能包装」而原样重跑，等于**静默取消超时**，慢查询会一直跑到底。
- 旧行为（任何错误都重跑一次）**废止**。

### 32.3 兼容性

- 纯行为修正：无 Schema、无 HTTP 接口变化；`fingerprint` 仍**不含** `statement_timeout_secs`（改超时不需要重建连接池）。
- SQLite 的缺口**明确保留**并记录在此，不再声称「三方言都有语句级超时」。

### 32.4 验收与反向用例

- `mysql_statement_timeout_cancels_slow_select_without_losing_the_raw_path`（MySQL 容器，**一个用例断言两件事**——CI 把 MySQL 固定到白名单端口，同二进制两个容器会抢同一端口）：
  - `statement_timeout_secs = 1` + `SELECT SLEEP(5)` ⇒ 返回错误且耗时 **< 4s**；
  - `SHOW TABLES` 正常返回（包装不了的语句仍走原样路径）。
- 单测 `mysql_wrappable_classifies_statements`：`SELECT` / `WITH` / 带前导注释的 `SELECT` 为真；`SHOW` / `DESCRIBE` / `EXPLAIN` 为假。
- **反向**：把兜底改回「任何错误都重跑」 ⇒ 第一条变红（SLEEP 跑满 5s 或直接成功）。

## 33. M11 D1 仪表盘统计（2026-10-29 冻结）

> 现状：仪表盘的「今日调用」「平均耗时」「调用趋势」由浏览器拉最近 ≤500 条审计记录现算（`frontend/src/views/dashboard/index.vue`）。超过 500 条/窗口就**静默少算**，且平均耗时只覆盖那 500 条——数字看起来精确，实际是错的。

### 33.1 端点

`GET /api/v1/dashboard/summary?days=<1..=90>`（缺省 **7**）

- 权限 **`datasource:read`**，**仅本租户**（与 §24 同一条边界）。
- `days` 非整数或不在 `1..=90` ⇒ **400**。

### 33.2 响应

```json
{
  "days": 7,
  "from": "2026-10-23",
  "to": "2026-10-29",
  "today_calls": 42,
  "total_calls": 1234,
  "failed_calls": 12,
  "avg_duration_ms": 37,
  "by_day": [
    { "date": "2026-10-23", "calls": 10, "failed": 1, "avg_duration_ms": 41 }
  ]
}
```

口径（**唯一来源 `audit_logs`**，与审计页一致）：

- 窗口 = `[今天-(days-1) 的 UTC 00:00, 现在]`；`from` / `to` 为 UTC 日期（含两端）。
- `calls` 计**所有**审计行（含失败与拒绝）；`failed` 只计 `status <> 'ok'`。
- `avg_duration_ms` 只对 `duration_ms` 非空的行求平均并四舍五入；无样本 ⇒ **0**。
- `by_day` **补齐缺失日期**（缺的天给 `calls=0, failed=0, avg_duration_ms=0`），按日期升序，长度恒等于 `days`。
- `today_calls` 是「今天（UTC）自然日」的调用数，与 `days` 无关。
- 与 §24 的区别要写清：§24 的用量来自**配额计数器**（只计成功进入治理层的调用），本节来自**审计日志**（含失败）——两个数字本来就不该相等，页面上分别标注来源。

### 33.3 兼容性

纯新增端点；无迁移、无既有响应变化。前端仪表盘改用本节后，趋势图与平均耗时不再受「最多 500 条」限制。

### 33.4 验收与反向用例

- `dashboard_summary_fills_missing_days`（真 PG）：造 3 天数据（含失败行与 `duration_ms = NULL` 行）⇒ `by_day` 长度 = `days`、缺失日为 0、`avg_duration_ms` 只按有样本的算。
- `dashboard_summary_is_tenant_scoped`（真 PG）：他租户写入更大的计数 ⇒ 不出现。**反向**：去掉 `tenant_id` 过滤 ⇒ 变红。
- `dashboard_summary_rejects_out_of_range_days`：`days=0` / `days=91` ⇒ 400。

---

## 34. 后台单一写者与运行时状态版本（2026-10-30 冻结；实现已合入 #160/#161/#162）

> 起因：多副本下每个进程各持一份内存快照与后台循环 —— 策略/授权在**写请求所在进程**之外无限期陈旧；reconcile / 审计清理 / 事务回收 / 联邦刷新被每个副本各跑一遍。
> 本条为**追认冻结**：实现先落地（P0/P1），此处把对外可见的语义与不变量补进契约。

### 34.1 状态版本表

表 `platform_state_version(key TEXT PRIMARY KEY, version BIGINT, updated_at TIMESTAMPTZ)`，每个「会被多个进程读的快照」一行（当前：`tool_policies`、`role_grants`）。

- **写者**：在**同一事务**内 `version = version + 1` 并提交 —— 数据变更与版本变更原子；
- **读者**：比对版本，**仅当严格变大**时重载快照；相等或变小（库回滚/旧快照）不重载；
- **收敛上界**：30 秒（固定间隔对账，**不累加**，§14.1 #16）。写请求所在副本仍是立即生效。

### 34.2 后台任务的作用域（2026-11-01 修订）

> 原表述「后台任务（reconcile / 审计清理 / 事务 reaper / 联邦刷新）全局只有一个进程执行」把两类工作混为一谈：**共享库上的全局副作用**（重复执行会重复删除/重复劳动）与**每进程各自持有的内存状态**（只让一个进程执行会让其余副本永久陈旧）。P1 实施时按第一类处理，导致 standby 的注册表只在启动时对账一次。本节按作用域拆分。

| 循环 | 维护对象 | 作用域 | 规则 |
|---|---|---|---|
| 审计保留清理 `run_retention_loop` | 共享库行 + 归档文件 | **全局** | 单写者：worker 咨询锁，全局仅一个执行者 |
| 连接池 reconcile `run_reconcile_loop` | 本进程 `DataSourceRegistry` | **进程本地** | 每副本执行；否则 standby 切换后缺新建/变更的数据源 |
| 会话事务 reaper `run_reaper` | 本进程事务表 | **进程本地** | 每副本执行；否则非 leader 副本的过期会话不被回收 |
| 联邦目标刷新 `run_refresh_loop` | 本进程联邦快照 | **进程本地** | 每副本执行；否则非 leader 副本的 `tools/list` 长期陈旧 |

- worker 锁：`pg_try_advisory_lock(hashtext('dataaigateway:worker'))`，绑定**专用连接**（非业务池）；只保护**全局副作用**；
- 会话存活即持锁；连接断开锁自动释放，下一周期由其它副本竞争；
- 关闭开关：`runtime.leadership_enabled=false` ⇒ 全局副作用由所有副本执行（单实例/排障用，多副本下不安全）；**不影响**进程本地循环——它们本来就每副本执行；
- 数据面接管（拿到 `dataaigateway:dataplane`）后，注册表最迟在**一个 reconcile 周期（30s）**内追平；切换瞬间可能仍带上一轮（≤30s）快照，这是已接受的上界。

### 34.3 可观测性

指标 `platform_background_leader{lock="dataaigateway:worker"}` ∈ {0,1}，在获取/丢失/连接失败时更新。语义**仅覆盖全局副作用**的写者，**不**代表进程本地循环（reconcile / reaper / 联邦刷新）是否在跑——后者按 §34.2 每副本执行。

告警（`deploy/prometheus/alerts.yaml`）：`sum(platform_background_leader) by (job) == 0` 持续 5 分钟 ⇒ 后台任务停摆。
必须 **sum**：单副本是 follower 属正常，全集群为 0 才是故障（DB 不可达 / 锁被占死 / 令牌无权限）。

### 34.4 兼容性

- 纯内部机制：对外 REST / MCP 的路径、错误码、鉴权**均不变**；
- 迁移 `016_state_version.sql` 为**新增表 + 两行种子**，旧版本二进制不受影响；
- 单实例行为不变（多争一把锁；`leadership_enabled=false` 可完全回到旧行为）；
- §34.2 的 2026-11-01 修订只改变**哪些进程执行哪些循环**，对外 REST / MCP 响应、错误码、探针字段均不变。

### 34.5 验收与反向用例

- `policy_upsert_and_delete_bump_the_version` / `grant_replace_bumps_the_version`（真 PG16）：写路径必 bump；空删除**不** bump。
- `one_session_holds_the_lock_and_handover_works`（真 PG16）：同一键同时只有一个持有者；持有者断开后另一会话 2s 内接管。
- `follower_reconciles_within_one_tick`（真 PG16 + 两个真进程，`platform-server --test per_replica_loops`）：两个进程共享一个库，只有一个是 worker leader（`sum(platform_background_leader) == 1`），但**两个进程都会**对新插入的数据源产生 `platform_datasource_pool_reload_total`；
- `policy_change_reaches_the_other_replica_within_one_tick`（`platform-server --test state_convergence`）：A 上 `PUT …/policy` 关掉工具后，B 的 `GET /api/v1/mcp/tools` 必须在 60s（两个对账周期余量）内不再包含它；
- **反向**：去掉 upsert 的 bump ⇒ 第一条变红；把 `try_acquire` 改成恒真 ⇒ 第二条变红；把 reconcile 重新挂回 worker 锁 ⇒ 第三条的 follower 不再出指标、必须变红。

---

## 35. 数据面角色与主备探针（2026-10-30 冻结；**P2 代码已实现**，部署拆分见 progress §7 #59）

> 本条在**编码前**冻结：现状是单进程三监听、单副本 `Recreate`，重启窗口内服务全断，且 3001 没有独立探针。

### 35.1 角色

配置 `runtime.role`，取值 `all`（缺省，等价于今天）、`control`、`data`。

| 角色 | 监听 | 后台循环 | readiness 含 leader |
|---|---|---|---|
| `all` | 3000 + 3001 + 15020 | 参与选主 | 否（信息项） |
| `control` | 3000 + 15020 | 参与选主 | 否（信息项） |
| `data` | 3000（**仅探针面**）+ 3001 + 15020 | 参与选主 | **是（判定项）** |

缺省 `all` 时行为与今天完全一致。

> **2026-10-30 订正（P2 实施时发现）**：原表写 `data` 只监听 3001 + 15020，但 §35.2/§35.3 又要求 standby 的 `/system/check` 返回 503，而 k8s readiness 探的就是 3000 —— 两者不可能同时成立（探针永远失败 ⇒ Pod 永 NotReady）。现明确：`data` 也绑定 3000，但**只挂 `/api/v1/health` 与 `/api/v1/system/check`**，不挂任何业务路由；业务路由仍只在 `all` / `control`。这是加法（`all` 行为不变），无需新增错误码或字段。

### 35.2 数据面主备

- `role=data` 时，进程只有在持有 `pg_try_advisory_lock(hashtext('dataaigateway:dataplane'))` 时才 `bind` 3001；standby 不监听 3001，仅连库并预热快照/注册表；
- standby 的 `/system/check` 恒 503（`leader.ok=false`），Service 只把流量给 Ready 的 leader；
- leader 丢失（进程崩溃 / 连接断开）⇒ 锁随会话释放 ⇒ standby 在 **≤ 2 个探针周期**内接管（`periodSeconds` 建议 5s）。

### 35.3 `/system/check` 新增 `leader` 项

追加到 §31.2 的检查项末尾（**顺序固定**）：

| name | 判定 | detail |
|---|---|---|
| `leader` | `role != data` 或 `leadership_enabled=false` ⇒ 通过；`role=data` 时要求持有数据面锁 | `role=all` / `standby` / `leader` |

- 在 `all` / `control` 下是**信息项**（与 `pools` 同类，不参与健康判定）—— 否则多副本时非 leader 的副本会被摘流，管理 API 反而只剩一个入口；
- 在 `data` 下是**判定项**：未持锁 ⇒ 503 ⇒ 摘流量。

### 35.4 会话事务语义（不跨进程）

会话事务（§20.5）是**进程内内存态**，主备切换后在途事务不可恢复：

- 切换后客户端对旧事务句柄的调用返回**既有**错误码（不新增错误码），语义为「事务已失效」；
- 新建事务不受影响；
- 该限制写入 §7 已知限制。

### 35.5 兼容性

- `runtime.role` 为**新增配置**，缺省 `all` ⇒ 升级不改变行为；
- `/system/check` 的 `status` 取值（`ok` / `degraded`）不变，仅新增一个 `checks` 项；
- 单容器部署（compose 单服务 / k8s 单 Deployment）可继续用 `all`，无需改动。

### 35.6 验收与反向用例（已补齐，2026-10-30）

- `kill -9` leader：standby 在 ≤2 个探针周期内 Ready 并接管，`/api/v1/health` 全程 200；
- 拆分形态 e2e：现有 14 个 Playwright spec 零改动通过（前端只打 8080）；
- **反向**：去掉 `role=data` 的 leader 判定 ⇒ 两个进程会同时 `bind` 3001，用例必须抓到（address already in use / 双 leader）。

## 36. 数据源标签（2026-11-06 冻结，additive）

### 36.1 存储

```sql
ALTER TABLE datasources ADD COLUMN tags TEXT[] NOT NULL DEFAULT '{}';
CREATE INDEX idx_datasources_tags ON datasources USING GIN (tags);

CREATE TABLE tenant_tags (
    tenant_id  TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, name)
);
```

- 迁移：`017_datasource_tags.sql`（先落地者取号）。
- 标签是**租户内自由文本**，但登记在 `tenant_tags` 统一管理：改名 / 删除对全租户生效。
- 规范化：`trim` 后转小写；长度 1..=32 字符（Unicode 标量）；禁止逗号与换行；同一数据源规范化后重复 ⇒ **400**；单数据源上限 20 个。
- 写数据源时，`tags` 中未登记的名字在同一事务写入 `tenant_tags`（自动登记）。
- `datasources.tags` 是唯一事实来源；`tenant_tags` 只用于管理页与引用计数。

### 36.2 API

- `GET /api/v1/datasources?...&tags=dev,prod`：**AND**，SQL `tags @> ARRAY[...]`；空值 / 空串视为未筛选；未知标签 ⇒ 空结果（不 400）。
- `GET /api/v1/tags`：权限 `datasource:read`，`{items:[{name, datasource_count}]}`，按 `name` 升序。
- `PUT /api/v1/tags/{name}`：权限 `datasource:write`，body `{new_name}`；404 不存在、409 目标已存在；**原子**更新该租户所有 `datasources.tags` 与 `tenant_tags`。
- `DELETE /api/v1/tags/{name}`：权限 `datasource:write`；仍被引用 ⇒ **409**（带 `in_use` 计数）；`?force=true` 原子从所有数据源移除并删登记。
- 数据源 `GET/POST/PUT` 的响应 / body 新增 `tags: string[]`；`PUT` 整体替换，缺省 `[]` = 清空（与 `allowed_schemas` 同口径）。
- 全部按 `ctx.tenant_id` 过滤，跨租户 404。

### 36.3 变更审计

- §22.7 快照新增 `tags`；回滚按 `before.tags` 恢复。

### 36.4 前端

- 列表新增标签列与多选筛选（AND）；新建 / 编辑抽屉 `a-select mode="tags"`；设置页新增「标签管理」（改名 / 删除，删除显示引用数）。
- i18n 中英齐备（§16.3）。

### 36.5 兼容性

- 纯加法；不传 `tags` 的旧客户端除 `PUT` 会清空外无影响（旧客户端本就不传）。
- **反向用例**：把 `@>` 改成 `&&` ⇒ AND 用例变红；改名不级联 ⇒ 旧标签仍在。

## 37. 列脱敏策略集与绑定（2026-11-06 冻结，additive）

### 37.1 存储

```sql
CREATE TABLE mask_policies (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, name)
);

CREATE TABLE mask_policy_rules (
    policy_id  TEXT NOT NULL REFERENCES mask_policies(id) ON DELETE CASCADE,
    column_name TEXT NOT NULL,
    strategy   TEXT NOT NULL CHECK (strategy IN ('full','partial','null')),
    PRIMARY KEY (policy_id, column_name)
);

ALTER TABLE datasources ADD COLUMN mask_policy_id TEXT REFERENCES mask_policies(id) ON DELETE RESTRICT;
```

- 迁移：`019_mask_policies.sql`（按落地顺序取号）。
- **DDL 文案订正（2026-11-09）**：迁移 `019` 实际为 `tenant_id ... ON DELETE CASCADE`，本节原示例漏写；仅订正文案，无 schema 变更。租户级联删除时策略随租户删除，绑定的数据源先由 §5.4.2 删除。
- 列名规范化与匹配同 §25.1（小写、按列名、不区分大小写）。
- 绑定是**引用**：改策略规则后所有绑定源**下一次调用即生效**，无需重存数据源。

### 37.2 API

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| GET | `/api/v1/mask-policies` | `datasource:read` | `{items:[{id,name,rule_count,updated_at}]}` |
| POST | `/api/v1/mask-policies` | `datasource:write` | `{name, rules:[{column,strategy}]}` → `201 {id,...}` |
| GET | `/api/v1/mask-policies/{id}` | `datasource:read` | 含 `rules` |
| PUT | `/api/v1/mask-policies/{id}` | `datasource:write` | 整体替换 `name` / `rules` |
| DELETE | `/api/v1/mask-policies/{id}` | `datasource:write` | 被绑定 ⇒ 409；否则 204 |
| PUT | `/api/v1/datasources/{id}/mask-policy` | `datasource:write` | `{policy_id: string\|null}`；null = 解绑 |

- `name`：trim 非空、≤64、同租户唯一（409）。
- `rules`：空列名 / 未知策略 / 大小写重复 ⇒ 400（同 §25.3）。
- 策略 / 数据源跨租户 ⇒ 404。

### 37.3 生效语义（冻结）

- 生效集合 = 绑定策略规则 ∪ 该数据源 `column_masks`；**同名以本地掩码为准**。
- 未绑定 ⇒ 与 §25 完全一致。
- 执行点仍是 `McpRouter::dispatch`；每次调用一次查询取回「绑定 + 策略规则 + 本地覆盖」，不加缓存。

### 37.4 前端

- 设置页「脱敏策略」列表 + 编辑器（列名 / 策略 / 试算复用 §25.8）；编辑器支持**表单 / JSON** 两种模式，JSON 可直接粘贴规则数组批量导入，保存前校验列名、策略与大小写重复。
- 数据源「列脱敏」抽屉顶部增加绑定下拉，逐行标记「策略 / 本地覆盖」。

### 37.5 兼容性

- 纯加法；`mask_policy_id` 缺省 NULL ⇒ 现有行为不变。
- **反向用例**：解绑后策略掩码不再生效；同名本地覆盖优先；去掉租户条件 ⇒ 跨租户 404 变红。

## 38. API Key 编辑、轮换与过期（2026-11-06 冻结；修订 §18.2）

### 38.1 存储

- 迁移新增 `api_keys.expires_at TIMESTAMPTZ NULL`（按落地顺序取号，预期 018）；NULL = 永不过期（兼容存量）。
- `key_hash` 仍是唯一持久化的凭据；明文只在创建 / 轮换响应出现一次。

### 38.2 端点

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| PATCH | `/api/v1/api-keys/{id}` | `settings:manage` | `{name?, role?, datasource_ids?, expires_at?}` → `ApiKeyView` |
| POST | `/api/v1/api-keys/{id}/rotate` | `settings:manage` | `{key: ApiKeyView, raw_key}`；旧明文立即失效 |

- PATCH 校验同 §18.2 创建：role 不超过调用者；`datasource_ids` 全属本租户；name trim 非空 ≤64；`expires_at` 必须 > now（否则 400）；显式 `null` = 永不过期。**不改 `key_hash`**。
- rotate：原子替换 `key_hash`，不设宽限期、不保留旧 hash；已吊销 ⇒ 404；已过期 ⇒ 400 `key_expired`（先 PATCH 延期）。
- `ApiKeyView` 增加 `expires_at`；过期与吊销同口径 **401**，不区分原因。

### 38.3 CLI

- `platform-cli api-key rotate --tenant <id> --id <id>`：stdout 一次性输出 `{id, raw_key}`，不写日志。

### 38.4 兼容性

- 新列可空，旧 key 永不过期；旧客户端不传 `expires_at` 行为不变。契约 §18.2 早在 2026-10-28 写入 `expires_at?` 但此前未实现，本批属**实现追平契约**。
- **反向用例**：去掉过期判定 ⇒ 过期 key 仍可调用（红）；rotate 不换 hash ⇒ 旧 key 仍可用（红）。

## 39. 全局时区（2026-11-06 冻结）

### 39.1 配置

- 新增 `platform.timezone`（IANA 名称，缺省 `UTC`）；env `PLATFORM_TIMEZONE` 覆盖（§7）。
- **唯一时区来源**：不提供按租户 / 按用户覆盖。
- 非法名称 ⇒ 启动失败，不静默回退。

### 39.2 口径（冻结）

- 存储：时间点仍按 `TIMESTAMPTZ` / UTC 瞬时；时区只改「自然日边界」与「人类可读渲染」。
- 自然日 = 配置时区下的 00:00–24:00，作用于：
  - `tool_usage_daily.day`、`today_calls`、`GET /api/v1/usage`、`/dashboard/summary.by_day`；
  - 每日配额的 `day` 键与 `reset_at`（= 下一个本地 00:00）；
  - 审计查询缺省日界（显式带时间戳时按瞬时处理）；
  - 审计保留 cutoff（= 本地今天 00:00 − N 天）；
  - 归档 / 备份文件名时间戳（非零偏移用 `±HHMM`，UTC 仍用 `Z`）。
- JWT `iat` / `exp` 仍为 Unix 秒，不受影响。
- 历史 `tool_usage_daily` 行不回溯改写；切换点写入 `progress.md` 与升级说明。

### 39.3 API

- `GET /api/v1/auth/userinfo` 新增 `timezone`（IANA 字符串），不新增权限。
- 所有时间字段仍返回 UTC RFC 3339（`Z`），服务端不改写成本地时间。

### 39.4 前端

- 统一 `formatDateTime`（`Intl.DateTimeFormat` + 配置时区）替换 8 处裸 `created_at` 列；排序仍按原值。
- 仪表盘按日下钻的 `from/to` 按配置时区计算当天边界，再转 UTC ISO。

### 39.5 兼容性

- 缺省 `UTC` 与现状一致（文件名保持 `Z`）。
- **反向用例**：`Asia/Shanghai` 下配额 `reset_at` 必须是 `16:00Z`；去掉换算 ⇒ 变红。


## 40. 数据源创建 id 冲突（2026-11-09 冻结，additive）

### 40.1 语义

- `POST /api/v1/datasources` 的 `id` 是**全局命名空间**（MCP 工具名 `<id>_<tool>`、外部目标名与它互斥，见 §18.3）。
- `id` 已被**其它租户**占用 ⇒ **409**，message 固定为 `datasource id is already in use`；不得返回所有者、租户或额外存在性信息。
- 同租户同 id 保持既有 upsert 语义（`PUT` 仍是规范更新入口）；本批不改。
- 并发下依赖 `datasources.id` 主键 / PostgreSQL `23505`，同样映射 **409** 与同一 message。

### 40.2 理由

- 403 的语义是「无权限」，会误导管理端调用方，并明确暗示该 id 已被占用；409 才是「创建冲突」的准确语义。
- 409 仍只表示「这个 id 不可用」，不区分同租户 / 其它租户；不新增跨租户可读信息。

### 40.3 兼容性

- 仅该错误路径从 403 改为 409；envelope `{code,data,message}` 形状不变，`code=409`。
- 现有客户端若按 403 分支处理该场景需同步；同租户 create 行为不变。
- 无迁移、无 schema 变更。

### 40.4 验收与反向用例

- 真 PG16：租户 A 持有 id `X`，租户 B `POST` 同 id ⇒ **409**；A 的行租户不变，B 无该行。
- 反向：去掉租户检查 ⇒ `save` 的 upsert 会把行改到调用者租户，用例变红。

## 41. `inspect_metadata`（2026-11-09 冻结，additive）

### 41.1 工具与可见性

- 工具名：`<ds>_inspect_metadata`，第 **8** 个 per-data-source 只读工具；加入 `BASE_TOOLS`。
- 可见性、策略（`enabled` / `confirm_required` / `max_rows` / `timeout_secs` / `qps` / `daily_quota`）、租户硬边界与审计完全复用现有工具路径；跨租户 404。
- 不返回任何行数据；只读 catalog。

### 41.2 入参

```json
{
  "schema": "public",
  "tables": ["users", "orders"],
  "cursor": null,
  "limit": 50
}
```

- `schema`：可选；省略按 §8.3 #5 解析默认值。显式值先过 `guarded_schema`（不在白名单 → `Forbidden`）；不存在 → `BadRequest: missing_schema`。
- `tables`：可选；元素为**非空表名原文**（字符集不再受限，见 §47.1），最多 **50** 个；重复元素去重。未提供的表**静默跳过**，不报错；空数组 = 该 schema 全部表。
- `limit`：每页表数，缺省 **50**，clamp 到 `[1, 200]`。
- `cursor`：keyset 游标，编码 `(schema, table)`；TTL 600s，绝对过期；绑定数据源 + schema + `tables` 过滤集合。错误消息以 `invalid cursor` / `cursor expired` 开头。

### 41.3 出参

```json
{
  "schema": "public",
  "tables": [
    {
      "schema": "public",
      "table": "users",
      "table_type": "BASE TABLE",
      "engine": null,
      "charset": null,
      "comment": null,
      "estimated_rows": null,
      "data_length": null,
      "index_length": null,
      "columns": [
        {
          "name": "id",
          "ordinal": 1,
          "data_type": "integer",
          "nullable": false,
          "default": null,
          "comment": null,
          "charset": null,
          "collation": null
        }
      ],
      "primary_key": ["id"],
      "indexes": [
        { "name": "users_pkey", "unique": true, "columns": ["id"] }
      ],
      "foreign_keys": [
        {
          "name": "orders_user_id_fkey",
          "columns": ["user_id"],
          "referenced_schema": "public",
          "referenced_table": "users",
          "referenced_columns": ["id"]
        }
      ]
    }
  ],
  "truncated": false,
  "next_cursor": null
}
```

- 所有字段固定出现；不支持的能力返回 `null` 或 `[]`，不省略键。
- `primary_key`：无主键为 `[]`；`indexes` / `foreign_keys` 无则为 `[]`。
- 排序固定 `schema ASC, table ASC`；`truncated` 表示本页之后仍有表；`next_cursor` 仅在该情况下非 `null`。
- SQLite：`engine` / `charset` / `comment` / `estimated_rows` / `data_length` / `index_length` 为 `null`；索引与 FK 从 `PRAGMA index_list/index_info`、`PRAGMA foreign_key_list` 读取。
- PG / MySQL：从 `information_schema` 与 catalog 读取；无权限或不可得的统计字段为 `null`。

### 41.4 安全与限制

- 只返回 `allowed_schemas` 内的对象；过滤必须在下发/分页前生效（同 §8.3 #10 的缺陷口径）。
- 表名、索引名、约束名均按 plain identifier 处理，不拼接未校验的 SQL。
- 单表列数、索引数不设额外截断；由分页控制表数量，响应仍受 `max_bytes` 出口预算约束。

### 41.5 兼容性

- 纯加法：现有 7 个工具的名称、入参、返回形状不变；`BASE_TOOLS` 由 7 个增至 8 个，`gateway_status.tool_total` 与前端工具计数同步。
- 无迁移、无 schema 变更。

### 41.6 验收与反向用例

- 真 PG / MySQL 容器：建带主键、唯一索引、外键、列注释的表，断言 `columns` / `primary_key` / `indexes` / `foreign_keys` 字段与值；SQLite 单测覆盖同样结构。
- 白名单：`secret` schema 的表不出现在结果；过滤后分页。
- 游标：limit=1 连续取两页，不重复、不遗漏；换 schema / tables 后旧游标报错。
- **反向**：去掉 `allowed_schemas` 过滤 ⇒ 隐藏 schema 的表出现在结果，用例变红。

## 42. 批量 `sample_tables`（2026-11-09 冻结，additive）

### 42.1 工具与可见性

- 工具名：`<ds>_sample_tables`，第 **9** 个 per-data-source 只读工具；加入 `BASE_TOOLS`。
- 可见性、策略（`enabled` / `confirm_required` / `max_rows` / `max_bytes` / `timeout_secs` / `qps` / `daily_quota`）、租户硬边界与审计复用现有路径；跨租户 404。
- 单表采样语义与 `sample_data` 一致；本工具只是有界的多表版本。

### 42.2 入参

```json
{
  "schema": "public",
  "tables": ["users", "orders"],
  "limit": 100,
  "max_bytes": 1048576
}
```

- `schema`：可选；解析、白名单与存在性同 §41.2（显式不在白名单 → `Forbidden`；不存在 → `missing_schema`）。
- `tables`：必填，`1..=20` 个**非空表名原文**（字符集不再受限，见 §47.1；`images-keyword`、含空格/中文的合法名字均接受）；重复元素 ⇒ **400**；未知表**不是**请求级错误，按 §42.3 在对应项返回 `table_not_found`。
- `limit`：**每表**行数，缺省 **100**，clamp 到 `[1, 1000]` 与策略 `max_rows` 的较小值。
- `max_bytes`：所有样本 `rows` 的**总**序列化预算，缺省策略值 / 全局值；`[1024, 策略上限]`，超过策略上限 ⇒ `max_bytes_exceeds_limit`（同 §19.1.1，不静默 clamp）。

### 42.3 出参

```json
{
  "schema": "public",
  "samples": [
    {
      "table": "users",
      "columns": ["id", "name"],
      "rows": [[1, "ada"]],
      "row_count": 1,
      "truncated": false,
      "error": null
    },
    {
      "table": "missing",
      "columns": [],
      "rows": [],
      "row_count": 0,
      "truncated": false,
      "error": { "code": "table_not_found", "message": "table `missing` not found" }
    }
  ],
  "truncated": false
}
```

- `samples` 与请求 `tables` **一一对应、顺序一致**；成功项 `error = null`，失败项 `columns/rows` 为空且 `row_count = 0`。
- 单表失败错误码：`table_not_found`（不存在）、`query_failed`（适配器执行失败，message 为真实错误）、`budget_exceeded`（总预算不足）。
- 总预算按输入顺序累计各表 `rows` 的 JSON 序列化长度；下一张表放不下时，该表及之后所有表返回 `budget_exceeded`（空 rows），顶层 `truncated = true`。
- 单表 `truncated` 来自采样上限；顶层 `truncated` 只表示「有表因预算未执行」。
- 脱敏仍在出口统一应用（`McpRouter::dispatch` 的同一路径），对每个 `samples[].rows` 生效。

### 42.4 错误与限制

- 请求级错误（不处理任何表）：空 `tables`、超过 20、重复表、空表名 ⇒ **400**（非空名字不再因字符集被拒，见 §47.1）；schema 不在白名单 ⇒ **Forbidden**；schema 不存在 ⇒ `missing_schema`；`max_bytes` 越界 ⇒ `max_bytes_exceeds_limit`。
- 表级错误不改变 HTTP/MCP 成功状态：调用成功返回 200/JSON-RPC result，由 `samples[].error` 表达。
- 不新增 SQL 拼接入口：表名按方言安全引用（§47.1）后交给现有 `sample_data` 路径。

### 42.5 兼容性

- 纯加法：`sample_data` 的单表入参/出参不变；`BASE_TOOLS` 由 8 个增至 9 个，`gateway_status.tool_total`、前端工具清单与 Skill 同步。
- 无迁移、无 schema 变更。

### 42.6 验收与反向用例

- 三方言：两张存在表 + 一张不存在表 ⇒ 200，`samples[0/1].error = null`、`samples[2].error.code = table_not_found`；顺序与请求一致。
- 预算：把 `max_bytes` 设为只够第一张表，第二张起 `budget_exceeded`、顶层 `truncated = true`。
- 脱敏：对其中一列配置 `full`，两表同名列都必须被打码。
- **反向**：把表级失败改成整单失败 ⇒ 混合用例变红；去掉预算判定 ⇒ 超预算用例变红。

## 43. `table_stats`（2026-11-09 冻结，additive）

### 43.1 工具与可见性

- 工具名：`<ds>_table_stats`，第 **10** 个 per-data-source 只读工具；加入 `BASE_TOOLS`。
- 可见性、策略、租户硬边界与审计复用现有路径；跨租户 404。
- 单表统计，不返回行数据。

### 43.2 入参

```json
{
  "schema": "public",
  "table": "users",
  "checksum": false
}
```

- `schema`：可选；解析、白名单与存在性同 §41.2。
- `table`：必填**非空表名原文**（字符集不再受限，见 §47.1）；不存在 ⇒ `BadRequest: table_not_found`。
- `checksum`：可选，缺省 `false`；仅 MySQL 在 `true` 时执行 `CHECKSUM TABLE`，其它方言返回 `checksum = null`（不报错）。

### 43.3 出参

```json
{
  "schema": "public",
  "table": "users",
  "engine": "InnoDB",
  "estimated_rows": 123,
  "data_length": 16384,
  "index_length": 0,
  "auto_increment": 42,
  "checksum": null
}
```

- 所有字段固定出现；不支持的能力返回 `null`。
- `estimated_rows`：MySQL `TABLE_ROWS`、PG `reltuples`（估算）、SQLite `null`；口径同 §15.2。
- `data_length` / `index_length`：MySQL 对应列，PG 用 `pg_relation_size` / `pg_indexes_size`，SQLite `null`；单位字节。
- `engine` / `auto_increment`：MySQL 对应列；PG / SQLite `null`。
- `checksum`：MySQL `CHECKSUM TABLE` 的十进制字符串（避免 JS 精度问题）；未请求或非 MySQL 为 `null`。

### 43.4 安全与限制

- 表名先过 plain identifier 校验；schema 过滤先于统计查询。
- `checksum=true` 在 MySQL 上可能扫表，受工具策略 `timeout_secs` 约束；失败按普通工具错误返回。
- 不新增 SQL 拼接入口；PG / SQLite 不执行额外统计 SQL 时返回 `null`。

### 43.5 兼容性

- 纯加法；`BASE_TOOLS` 由 9 个增至 10 个，`gateway_status.tool_total`、前端工具清单与 Skill 同步。
- 无迁移、无 schema 变更。

### 43.6 验收与反向用例

- MySQL 容器：建带主键、二级索引、AUTO_INCREMENT 的表；`checksum=false` 断言 engine / estimated_rows / data_length / index_length / auto_increment，`checksum=true` 返回非空字符串。
- PG 容器：断言 `data_length` / `index_length` 非空、`engine` / `auto_increment` / `checksum` 为 null。
- SQLite：所有统计字段为 null，但 schema/table 仍返回。
- 白名单 / 不存在表：隐藏 schema 的 `table_stats` 必须 `Forbidden`；未知表 `table_not_found`。
- **反向**：去掉 schema 白名单检查 ⇒ 隐藏 schema 可读；去掉 `checksum` 条件 ⇒ `checksum=false` 仍扫表 / 返回非 null。

## 44. 无状态 schema 快照 `schema_snapshot`（2026-11-09 冻结，additive）

### 44.1 工具与可见性

- 工具名：`<ds>_schema_snapshot`，第 **11** 个 per-data-source 只读工具；加入 `BASE_TOOLS`。
- 复用现有可见性、策略、租户硬边界与审计；跨租户 404；不返回行数据。
- **完全无状态**：不建表、不落盘、不跨调用缓存。

### 44.2 入参

```json
{
  "schema": "public",
  "tables": ["users", "orders"]
}
```

- `schema`：可选；解析、白名单与存在性同 §41.2。
- `tables`：可选；最多 50 个**非空表名原文**（字符集不再受限，见 §47.1），重复去重，未知表静默跳过；空/省略 = 该 schema 全部表（同 §41.2）。
- 无 `cursor` / `limit`：快照必须完整，内部按 200 表/页取完；工具自己负责有界退出。

### 44.3 出参

```json
{
  "schema": "public",
  "hash": "sha256:9f2c…",
  "table_count": 2,
  "tables": [
    {
      "schema": "public",
      "table": "users",
      "table_type": "BASE TABLE",
      "columns": [
        { "name": "id", "ordinal": 1, "data_type": "integer", "nullable": false, "default": null, "comment": null }
      ],
      "primary_key": ["id"],
      "indexes": [
        { "name": "users_pkey", "unique": true, "columns": ["id"] }
      ],
      "foreign_keys": [
        { "name": "orders_user_id_fkey", "columns": ["user_id"], "referenced_schema": null, "referenced_table": "users", "referenced_columns": ["id"] }
      ]
    }
  ]
}
```

- **归一化规则**（哈希与输出共用同一份 JSON）：
  - 表按 `schema, table` 升序；列按 `ordinal` 升序；索引 / 外键按名称稳定排序；`primary_key` 保留列序。
  - `data_type` 去空白并转小写；`default` / `comment` 保留原值（null 保持 null）。
  - **排除**易变统计：`engine` / `estimated_rows` / `data_length` / `index_length` / `auto_increment` / `checksum` / `charset` / `collation` 不进入快照。
- `hash = "sha256:" + hex(SHA-256(canonical JSON of {schema, tables}))`；同一 schema 在无 DDL 变化时必须稳定。
- `table_count` = 归一化后的表数；`tables` 为完整归一化列表，不分页。

### 44.4 安全与限制

- 白名单先于取数；表名按方言安全引用（§47.1）；不拼接未转义 SQL。
- 内部最多翻 50 页（10,000 张表）；超出 ⇒ `BadRequest: schema_too_large`。
- 快照不持久化、不跨调用复用；客户端自行保存 hash 做比对。

### 44.5 兼容性

- 纯加法；`BASE_TOOLS` 由 10 个增至 11 个，`gateway_status.tool_total`、前端清单与 Skill 同步。
- 无迁移、无 schema 变更。

### 44.6 验收与反向用例

- SQLite / PG / MySQL：同一 schema 连续两次快照 ⇒ `hash` 相同，`table_count` 一致。
- 加列 / 改索引后再次快照 ⇒ `hash` 变化；只改易变统计（行数、size）⇒ `hash` 不变。
- 白名单：隐藏 schema 的 `schema_snapshot` 必须 `Forbidden`；未知表被跳过。
- **反向**：把 `estimated_rows` 纳入哈希 ⇒ 仅统计变化时 hash 变红；去掉排序 ⇒ 同 schema 两次快照 hash 不稳定。

## 45. 结构化错误码（B3-03 Phase 1，2026-11-09 冻结，additive）

> 修订 §1：失败响应不再固定 `data: null`，而是携带 `data.error`；HTTP 状态码、顶层 `code`、`message` 均不变。MCP 面业务码放 `error.data.code`，JSON-RPC 协议码不变。

### 45.1 形状

HTTP：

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

- `data.error.code`：下表的稳定字符串码；发布后**永不复用**。
- `data.error.message`：与顶层 `message` 相同，人类可读，**不承诺稳定**。
- `data.error.retryable`：布尔；客户端可据此决定是否重试。
- `data.error.details`：**冻结对象**；字段按下表固定出现，未知/不可得值为 `null`，不得新增未登记字段。
- 429 时 `data` 同时保留 §10.3 的 `retry_after_secs` / `quota_remaining` / `reset_at` 顶层字段。

MCP：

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

- **429**：仍返回 JSON-RPC error（协议码 -32000）；`error.data` 保留旧 `retry_after_secs` / `quota_remaining` / `reset_at`，并补 `retryable` 与 `details`。
- **非 429**：**保持 tool-result 语义**，不改成 JSON-RPC error：
  ```json
  {
    "content": [{ "type": "text", "text": "SQL rejected by read-only guard: ..." }],
    "structuredContent": {
      "error": { "code": "sql_rejected", "retryable": false, "details": { "reason": "write_statement" } }
    },
    "isError": true
  }
  ```
  客户端忽略 `structuredContent` 时行为与旧版完全一致；读新字段时与 HTTP `data.error` 同码同 details。

### 45.2 词表与 details（冻结）

| 业务码 | 来源 | HTTP | retryable | details 字段 |
|---|---|---:|---|---|
| `unauthorized` | `Unauthorized` / `GatewayError::Unauthorized` | 401 | false | `{}` |
| `forbidden` | `Forbidden` | 403 | false | `{}` |
| `datasource_not_found` | `DataSourceNotFound` | 404 | false | `datasource_id: string` |
| `credential_not_found` | `CredentialNotFound` | 404 | false | `datasource_id: string` |
| `tool_not_found` | `ToolNotFound` | 404 | false | `tool: string` |
| `transaction_not_found` | `TransactionNotFound` | 404 | false | `{}` |
| `not_found` | 自定义 `ApiError` 404（tags / api-keys / tenants / support-sessions 等） | 404 | false | `resource: string\|null` |
| `sql_rejected` | `SqlRejected` | 400 | false | `reason: string` |
| `sql_parse_error` | `SqlParseError` | 400 | false | `position: integer\|null` |
| `invalid_argument` | `BadRequest` | 400 | false | `field: string\|null` |
| `confirmation_required` | `ConfirmationRequired` | 409 | false | `tool: string` |
| `conflict` | `Conflict` | 409 | false | `resource: string\|null` |
| `transaction_rejected` | `TransactionRejected` | 400 | false | `reason: string` |
| `transaction_limit_reached` | `TransactionLimitReached` | 409 | true | `datasource_id: string`、`limit: integer` |
| `quota_exceeded` | `QuotaExceeded` / `GatewayError::QuotaExceeded` | 429 | true | `quota_remaining: integer\|null`、`reset_at: string\|null`、`retry_after_secs: integer\|null` |
| `rate_limited` | `GatewayError::RateLimited` | 429 | true | `retry_after_secs: integer`、`quota_remaining: null`、`reset_at: null` |
| `config_error` | `Config` | 500 | false | `{}` |
| `database_error` | `DatabaseError` | 500 | false | `db_type: string\|null` |
| `ssh_tunnel_unreachable` | `SshTunnelUnreachable`（§46.6，2026-11-10 新增） | 502 | true | `datasource_id: string` |
| `internal_error` | `Internal` / 未分类 | 500 | false | `{}` |

- 未识别变体一律回落 `internal_error`（fail-safe，不 panic）。
- **本词表 2026-11-10 由 19 个扩到 20 个**（`ssh_tunnel_unreachable`，§46 SSH 隧道，additive）：既有 19 个的状态码、`retryable`、`details` 全部不变。
- `details` 只放调用者已可见的标识；禁止所有者、租户内部 id、SQL 全文、凭证、配置值。
- `sql_rejected.reason` 使用稳定类别（如 `write_statement` / `system_schema` / `schema_not_allowed`），不是完整错误文案。

### 45.3 兼容性

- 顶层 `code` 仍是 HTTP 状态码；`message` 不变；HTTP 状态码不变。
- **唯一破坏点**：失败时 `data` 从 `null` 变为对象；旧客户端若严格断言 `data === null` 需适配。发布说明与 Skill 必须标注。
- 本阶段不改顶层 `code` 的类型；字符串化属未来 major，不在 v0.1.x。
- 新增字段只增不改；业务码发布后不复用、不改名。
- 2026-11-10 追加 `ssh_tunnel_unreachable`（§46.6）：纯新增，旧客户端读到未知业务码时按其原有「未知码回落」逻辑处理即可。

### 45.4 实施切片

| 切片 | 内容 | 改 wire |
|---|---|---|
| S1 | `platform-core` 的 `ErrorCode` 枚举、`PlatformError::error_code()` / `details()` 与穷举映射 | 否 |
| S2 | admin `data.error`（含 429 legacy 字段） | 是 |
| S3 | MCP `error.data.code` / `retryable` / `details` | 是 |
| S4 | 前端 / Skill / SDK 改用业务码 | 否 |
| S5 | 文档与弃用说明 | 否 |

S2 / S3 各自独立 PR，本契约已冻结其形状。

### 45.5 验收与反向用例

- 穷举 `PlatformError` / `GatewayError` / 自定义 `ApiError` 变体 → **20 个**业务码唯一、`retryable` 与 HTTP 状态固定；未知变体回落 `internal_error`。
- `ssh_tunnel_unreachable`（§46.6）：隧道层失败必须是 502 + `retryable: true`，且不得落成 `database_error`（否则前端无法区分「跳板机不通」与「数据库不通」）。
- HTTP 400/401/403/404/409/429/500 各一条 golden：`data.error.code` 存在、旧 `code` / `message` 逐字不变。
- 429：`data.error.details` 与顶层 `retry_after_secs` / `quota_remaining` / `reset_at` 数值一致。
- MCP：429 的 `error.data.code` 与 REST 同码；非 429 的 `structuredContent.error.code` 与 REST 同码，且 `isError=true`、文本内容不变。
- **反向**：去掉 `data.error` ⇒ 新客户端用例变红；把 message 改成随机文案 ⇒ 业务码断言仍绿。

## 46. SSH 隧道数据源（2026-11-10 冻结，additive）

> 动机：客户库多在内网、仅跳板机可达；现状只支持网关直连 `host:port`（`platform-datasource/src/registry.rs:321`）。
> 计划书：`docs/ssh-tunnel-plan.md`（v0.2）。本节只冻结**形状与语义**，实现按计划书 S0–S6 切片推进。

### 46.1 形状与语义

出站（`DataSourceDto`，`GET/POST/PUT /api/v1/datasources`、`/datasources/{id}`、`/datasources/{id}/test`）：

```json
{
  "ssh_tunnel": {
    "host": "bastion.example.com",
    "port": 22,
    "user": "gateway",
    "auth": "password",
    "host_key_sha256": "SHA256:Ab3...",
    "connect_timeout_secs": 10,
    "keepalive_secs": 30
  },
  "has_ssh_secret": true
}
```

入站（同一批端点）额外接受三个**只写**字段：`ssh_password`、`ssh_private_key`（OpenSSH/PEM 文本）、`ssh_private_key_passphrase`。

语义（冻结）：

1. `ssh_tunnel` 描述**跳板机**；数据源原有 `host` / `port` 仍表示**数据库端点**，解析视角为跳板机（可为跳板机侧内网 DNS 名）。**不新增** `target_host` / `target_port`。
2. 隧道由 `platform-server` 进程内建立，本地监听 **`127.0.0.1` 临时端口**，不监听 `0.0.0.0`，不对外暴露、不注册到任何发现面。
3. 未传 `ssh_tunnel`（含显式 `null`）⇒ 直连，行为与 §8.1 现状完全一致。
4. `auth` 只允许 `password` / `private_key`；凭据更新语义同 §9.3：**缺省或空串 = 沿用**；换 `auth` 必须同时给新凭据。
5. 一个数据源的读池与写池（§20.2）**共用同一条隧道**，不各建一条。
6. `db_type=sqlite` 不支持隧道。

### 46.2 校验（`400 invalid_argument`，`details.field` 指明字段）

| 规则 | 说明 |
|---|---|
| `db_type=sqlite` + `ssh_tunnel` | 拒绝 |
| `host` 非空、`port` ∈ 1..=65535、`user` 非空且 ≤64 字符 | 拒绝 |
| `auth` ∈ {`password`,`private_key`} | 未知值拒绝 |
| `host_key_sha256` 匹配 `^SHA256:[A-Za-z0-9+/]{43}$` | 缺失或格式错拒绝（`PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY=true` 例外，见 46.6） |
| `connect_timeout_secs` ∈ 1..=10 | 必须显著小于建池超时 30s（§9.5.1 / `reconcile.rs` `POOL_OPEN_TIMEOUT`） |
| `keepalive_secs` ∈ {0} ∪ 10..=300（0 = 关闭） | 超界拒绝 |
| 私钥可被 SSH 库解析（含 passphrase 解密） | 解析失败拒绝 |

### 46.3 存储（迁移 `021_ssh_tunnel.sql`，additive）

```sql
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_tunnel JSONB;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_secret_enc TEXT;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_key_version INT;
ALTER TABLE datasources ADD CONSTRAINT datasources_ssh_secret_needs_tunnel
  CHECK (ssh_secret_enc IS NULL OR ssh_tunnel IS NOT NULL) NOT VALID;
```

- `ssh_tunnel` 只存非密字段；`ssh_secret_enc` 存 AES-256-GCM 密文（含 nonce 的既有封装格式）。
- `NOT VALID`：存量行不受扫描约束，代码侧同样校验。
- 不加唯一约束：多个数据源可共用同一跳板机。

### 46.4 加密作用域（§9.2 additive）

现 AAD 恒为 `datasource_id`（`platform-datasource/src/crypto.rs:205/267`），使「DB 口令密文」与「SSH 密钥密文」**可互换**。

- 新增 `encrypt_scoped(scope, datasource_id, plaintext)` / `decrypt_scoped(scope, datasource_id, ciphertext)`，AAD = `format!("{datasource_id}#{scope}")`，`scope` ∈ {`db-credential`,`ssh-secret`,`user-totp`}。
- SSH 密钥**只**用 `ssh-secret` 作用域读写；用户 TOTP secret **只**用 `user-totp` 作用域读写，其绑定 id 为 `user.id`。
- 既有 `encrypt` / `decrypt` 的签名与 AAD **不变**（存量密文可解），二者并存。
- 反向用例：`db-credential` 作用域密文用 `ssh-secret` 作用域解密必须失败。

### 46.5 指纹（§9.5.1 additive）

`platform-datasource::fingerprint` 追加两项，使「改隧道 ⇒ 重建池」成立：

```text
"ssh_tunnel":        规范化 JSON（键排序、缺省值补齐）
"ssh_secret_digest": sha256(ssh_secret_enc) 十六进制；无密钥为 null
```

用密文摘要而非明文：AEAD 每次 nonce 随机，重新保存同一口令也会触发一次重建（语义正确：凭据可能已轮换）。只改 `name` / `statement_timeout_secs` 仍不重建。

### 46.6 错误、业务码与开关

**新增业务码（§45.2 / §45.3 additive，词表 19 → 20）**：

| 业务码 | 来源 | HTTP | retryable | details |
|---|---|---:|---|---|
| `ssh_tunnel_unreachable` | `PlatformError::SshTunnelUnreachable`（新增变体） | 502 | true | `datasource_id: string` |

- 适用范围：跳板机不可达 / TCP 超时 / SSH 握手失败 / 主机密钥不匹配 / 认证失败 / 隧道会话中断。
- **不得**把隧道层失败落成 `database_error`：前端与 Skill 需要区分「跳板机不通」与「数据库不通」。
- 目标库自身拒绝连接（隧道已 Up）仍报 `database_error`。
- MCP 侧：非 429 走 `structuredContent.error.code = ssh_tunnel_unreachable`（`retryable=true`），429 形状不变。
- `PlatformError::http_status()` 需新增 502 分支；`ErrorCode` 追加枚举项与 `as_str`。

**开关**：`PLATFORM_SSH_TUNNEL_ENABLED`（默认 **false**）。

| 状态 | 行为 |
|---|---|
| 关闭 + 写入带 `ssh_tunnel` | `400 invalid_argument`（`field=ssh_tunnel`） |
| 关闭 + 库中已有带隧道的源 | 建池**失败**并报 `config_error: ssh tunnel disabled by server configuration`；**禁止**回落直连 |
| 关闭 + 读列表/详情 | 正常返回（只读不拦） |

**不安全开关**：`PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY`（默认 false）允许省略 `host_key_sha256`；打开时每次建池 `warn!` 并打指标，审计快照标记 `ssh_host_key_pinned=false`。

### 46.7 兼容性

| 维度 | 影响 |
|---|---|
| 旧客户端不传新字段 | 行为不变（未知字段被忽略） |
| 存量数据（三列 NULL） | 直连路径 |
| 旧二进制 + 新库 | 列是新增的，查询显式列举列 ⇒ 不受影响；回滚只需回退代码 |
| 前端旧版 | `ssh_tunnel: null` / `has_ssh_secret: false` 向后兼容 |
| MCP 数据面 | 工具名 / 入参 / 出参零变化 |
| 主密钥轮换 | `platform-cli credential reencrypt` 必须覆盖 `ssh_secret_enc`；未覆盖则该源建池失败并明确报错 |

### 46.8 验收与反向用例

- 建源携带合法 `ssh_tunnel` ⇒ 健康 `healthy`；目标库端口不对宿主发布时仍可 `list_tables`（真 PG16 + 真 sshd 容器）。
- 指纹不匹配 ⇒ 建池失败、`ssh_tunnel_unreachable`、健康 error 以 `ssh_tunnel:` 开头。
- 跳板机重启后 ≤ 重连预算内自愈（1/2/5/10s，封顶 10 次）。
- 出站只允许到配置的 `host:port` 的 `direct-tcpip`；拒绝 `exec` / `subsystem` / `tcpip-forward` / `forwarded-tcpip`。
- DTO 与审计快照不含密码 / 私钥 / 密文；只暴露 `has_ssh_secret`。
- **反向**：去掉隧道接线 ⇒ 真机用例变红；指纹不纳入隧道字段 ⇒ 重建用例变红；`decrypt_scoped` 忽略 scope ⇒ 换位用例变红；去掉主机密钥校验 ⇒ 错指纹用例变红；开关关闭时回落直连 ⇒ fail-closed 用例变红。

### 46.9 本版明确不做（已知限制，落 `progress.md §7`）

| 项 | 说明 |
|---|---|
| SSH 凭据的 `env` / `vault` / `k8s` 引用 | v1 只支持加密列（与 DB 口令一致） |
| 多级跳板（ProxyJump） | 单跳，避免隧道套隧道 |
| SSH agent / Kerberos / 证书认证 | 只做 password + private key |
| TLS 证书主机名校验 | 隧道后目标为 `127.0.0.1`，v1 不改变现有 TLS 行为；预留 `tls_server_name`（需另开契约） |
| 跨租户共享隧道 | 破坏 §18.1 租户边界，不做 |
| 每跳板机全局连接上限 | v1 无，靠运维手册约束 `MaxSessions` |

## 47. 0.0.12 缺陷修复：MySQL 合法标识符 / 默认库 / 5.5 只读事务（2026-11-16，additive）

> 来源：`dataaigateway-0.0.11-bug-report.md`（0.0.11 线上反馈）。本节修订 §41 / §42 / §43 / §44 的
> 「plain identifier」口径，并补充数据源入库校验与 MySQL 版本兼容；其余契约不变。

### 47.1 标识符口径（修订 §41.2 / §42.2 / §42.4 / §43.2 / §44.2 / §44.4）

- 目录类工具的 `table` / `tables` 元素按**表名原文**接受：非空即合法，不再限定 `[A-Za-z0-9_$]`；
  `images-keyword`、`system-goto page path`、`函数说明` 等 MySQL 合法标识符必须可用。
- 适配器**不得**把未转义的表名拼进 SQL：
  - PG / SQLite 用双引号，内部 `"` 翻倍；
  - MySQL 用反引号，内部 `` ` `` 翻倍；
  - 以绑定参数查询 catalog 的路径（`describe_table` / `table_stats`）保持参数化。
- 空字符串仍为请求级 400（`invalid table identifier`）；重复 / 数量上限不变。
- 安全性不变：转义后的名字只能作为标识符，不能改变语句结构；`sample_data` 仍走只读池。
- **兼容性**：此前被拒的合法名字现在可用；此前被接受的名字行为不变；空名字仍 400。

### 47.2 MySQL 默认库缺失（补充 §8.3 #5）

- MySQL 数据源在 `allowed_schemas` 为空且连接未指定库（`DATABASE()` 为 NULL）时，省略 `schema` 的
  目录类工具返回 `BadRequest`，消息以 `missing_default_schema` 开头，提示传 `schema` 或为数据源设置 `database`。
- 显式 `schema` 的行为不变（白名单 → 存在性）。

### 47.3 数据源入库校验（补充 §9.3 / §20.7 的管理面）

- `POST/PUT /api/v1/datasources` 与 `POST /api/v1/datasources/test`：MySQL 数据源必须提供非空
  `database`，否则 **400**（消息 `database is required for mysql data sources`）。
- 理由：MySQL 没有服务器默认库；空库连接会让省略 `schema` 的调用只能落到 `missing_default_schema`。
  PostgreSQL / SQLite 校验不变（SQLite 文件路径仍必填）。
- 存量行不受影响（启动注册不因缺 `database` 失败）；编辑该行时按新规则要求补 `database`。
- **兼容性**：旧客户端创建 MySQL 源必须带 `database`（此前可省略但功能不完整）；纯加法校验，wire 形状不变。

### 47.4 MySQL < 5.6.5 只读事务降级

- `START TRANSACTION READ ONLY` 自 MySQL 5.6.5 起支持，5.5.x 会报 1064。适配器首次取数时读
  `SELECT VERSION()` 并缓存能力：MySQL ≥ 5.6.5 / MariaDB ≥ 10.0 照旧开启只读事务；更老版本
  **跳过事务语句**（只读约束仍由 §8.3 守卫的语句白名单承担），查询正常执行。
- 不改 wire 形状、不改错误码、无配置项；未知版本按「支持」处理（保持现状）。
- **已知限制**：跳过 `READ ONLY` 后，只读保证仅剩守卫层（与 0.0.11 之前的行为一致）。

### 47.5 本版不做

- ~~不为 `execute_query` 默认放行 `information_schema`~~：已由 §49 放开空白名单下的只读访问；
  其它系统 schema 仍默认拒绝，非空白名单仍须显式列入。
- 不自动回填存量数据源的 `database`；无迁移。

### 47.6 验收与反向用例

- 真 MySQL：`images-keyword`、含空格 / 中文的表名 → `describe_table` / `sample_data` / `table_stats` 200；
  `sample_tables` 接受同名。
- 真 PG16 / SQLite：同上（含名字里带 `"` 的表）。
- **反向**：把转义改回裸拼 ⇒ 含引号 / 反引号的用例变红（语法错误或注入串被执行）；
  去掉 MySQL `database` 校验 ⇒ 无 `database` 创建 / 测试用例变红。
- MySQL 5.5 容器：`execute_readonly("SELECT 1")` 成功（无 1064）；MySQL 8 仍走只读事务
  （现有「读池拒写」用例即为反向断言）。

## 48. 数据源服务器版本探测（2026-11-16，additive）

- `HealthReport` 新增 **`server_version: string | null`**（可空；旧客户端忽略即可）。
- 语义：健康检查探测成功时附带一次轻量版本查询：
  - PostgreSQL：`current_setting('server_version')`（如 `16.16`）；
  - MySQL / MariaDB：`VERSION()`（如 `8.0.36`、`5.5.62-log`、`10.11.6-MariaDB-…`）；
  - SQLite：`sqlite_version()`（如 `3.45.1`）。
- **best-effort**：版本查询失败或权限不足时字段为 `null`，**不得**改变健康结论；健康检查的超时预算仍为 5s。
- 生效端点：
  - `POST /api/v1/datasources/test`（未保存探针）；
  - `POST /api/v1/datasources/{id}/test`（已保存源）。
  两者 200 响应直接返回该字段；`GET /api/v1/datasources` / `{id}` 中的 `health` 同形状。
- 前端：测试连接成功提示展示版本；MySQL < 5.6.5 额外提示只读事务降级（§47.4，仅提示，不阻断）。
- **兼容性**：纯加字段，无迁移、无新配置项、无新错误码；`HealthReport` 反序列化对缺失字段按 `null` 处理。

### 48.1 健康快照（2026-11-30，additive）

- **背景**：早期实现中 `GET /api/v1/datasources` 对当前页**逐行串行**做 live 探测（单源 5s 上限），异常/不可达源会拖慢整张列表；前端 30s 超时后整表被错误页替换，删除入口随之消失。
- **语义变更（additive）**：`GET /api/v1/datasources`、`GET /api/v1/datasources/{id}` 及 create/update/patch 响应中的 `health` 改为进程内**后台快照**：
  - 请求路径**不再**发起数据库探测；快照由后台 reporter 定期刷新，并可由 `POST /datasources/{id}/test` 回写。
  - 首轮探测完成前、`register`/`remove`/连接池重建之后，`health` 为 `null`；**`null` 表示「尚未探测」，不等于 unhealthy**。
  - 新鲜度以 `HealthReport.checked_at` 为准；不承诺固定刷新上限（一轮耗时随源数增长）。
  - 快照为每进程独立（多副本各自维护），与既有 registry 的进程内语义一致。
- **实时探测不变**：`POST /api/v1/datasources/{id}/test` 与 `POST /api/v1/datasources/test` 仍执行 live 探测（5s 预算不变）；前者成功后回写该源快照，后者（未保存源）不回写。
- **兼容性**：wire 形状不变（`health` 本就可空），无迁移、无新配置项、无新错误码；仅「列表/详情不再实时探测」及 `null` 语义变化。前端应把 `null` 显示为未知/`-`，不得显示为异常。

## 49. information_schema 只读访问（2026-11-16，additive）

- **语义**：`allowed_schemas` 为空（=「不限用户 schema」）时，`execute_query` 与 `execute_statement` 的只读语句
  允许引用 `information_schema`；其它系统 schema（PG `pg_catalog` / `pg_toast`，MySQL `mysql` /
  `performance_schema` / `sys`）仍默认拒绝。
- **非空白名单不变**：`information_schema` 必须显式列入（例如 `["bgmw1.0", "information_schema"]`），
  否则 `SqlRejected`。默认 schema 仍取列表第一个元素，因此业务库放第一位即可。
- **预检一致**：`POST /api/v1/mcp/sql/precheck` 使用同一判定（§8.3 #6），两处结论不会分叉。
- **安全边界**：空白名单的数据源本就没有 schema 级边界（可读全部非系统 schema），放行 catalog 不扩大该边界；
  有白名单的数据源保持精确匹配，避免读取隐藏 schema 的元数据。`mysql` / `performance_schema` / `sys` /
  `pg_catalog` 仍不可读。
- **兼容性**：仅改变空白名单下 `information_schema` 的判定（由拒变允许）；其它语句、错误码与返回形状不变。
  无迁移、无配置项。
- **验收与反向**：PG / MySQL 空列表 → `SELECT … FROM information_schema.*` 放行；`pg_catalog` / `mysql` /
  `sys` 仍拒；非空列表未列入 → 拒；预检与执行同结论。去掉 `is_catalog_schema` 例外 ⇒ 正向用例变红。

## 51. TOTP 两步验证（2026-11-30 冻结，additive）

### 51.1 算法与绑定

- RFC 6238 TOTP：HMAC-SHA1、6 位、周期 **30s**、校验窗口 **±1 步**；secret **20 字节**，Base32（RFC 4648，无 padding）展示。
- `otpauth://totp/DataAIGateway:{tenant}/{username}?secret=<b32>&issuer=DataAIGateway&algorithm=SHA1&digits=6&period=30`。
- 自助端点（均需已登录；除 login 外）：
  - `GET /api/v1/auth/totp/status` → `{enabled, pending}`。
  - `POST /api/v1/auth/totp/setup`（**需当前密码**）→ `{secret, otpauth_url, expires_at}`；生成 pending secret（**10 分钟**有效）；已启用 ⇒ 409。
  - `POST /api/v1/auth/totp/activate` `{code}` → 校验 pending secret 后启用（204）；无 pending/过期/错码 ⇒ 400；已启用 ⇒ 409。
  - `POST /api/v1/auth/totp/disable` `{password, code}` → 同时校验密码与当前码后清空（204）；未启用 ⇒ 409；密码/码错 ⇒ 400。
- **激活不消费步长**；仅登录成功时原子消费 `totp_last_step`：同一 30s 步长只能成功登录一次，重放/并发第二次 ⇒ 400「验证码已使用」。
- 每 challenge 最多 **5** 次失败；challenge 与失败计数为**进程内**状态（多副本各自独立）。
- secret 以 AES-256-GCM 存储于 `users.totp_secret_enc`（`CredentialRef` JSON 信封，scope `user-totp`，AAD = `{user.id}#user-totp`）；解密失败 **fail-closed** 返回 500，管理员可 reset。
- 本版**不做**恢复码 / WebAuthn / SMS / 按租户强制策略。

### 51.2 存储（迁移 `022_totp.sql`，additive）

```sql
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_secret_enc TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_pending_at TIMESTAMPTZ;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_enabled BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_last_step BIGINT;
ALTER TABLE users ADD CONSTRAINT users_totp_secret_when_enabled
  CHECK (NOT totp_enabled OR totp_secret_enc IS NOT NULL) NOT VALID;
```

- `NOT VALID`：存量行不受扫描约束，代码侧同样校验。
- `pending` 以 `totp_pending_at > NOW() - INTERVAL '10 minutes'` 判定；`activate` 清空 pending 时间但**不动** `last_step`。
- `consume_totp_step` 用单条 `UPDATE ... WHERE totp_enabled AND (totp_last_step IS NULL OR totp_last_step < $step)` 的 `rows_affected` 判定，跨副本不依赖读后写。

### 51.3 兼容性与回滚

- 未启用 TOTP 的登录响应仅新增 `totp_required: false`；会话端点、JWT、权限矩阵不变。
- 启用 TOTP 的登录为 opt-in 两阶段，challenge 不进 localStorage；前后端需同批部署。
- 迁移为纯加列/加 `NOT VALID` 约束，旧二进制可读；但应用 022 后回退旧二进制会因 schema ahead 被拒启动（既有 §19.2 机制，`PLATFORM_ALLOW_SCHEMA_AHEAD=1` 例外）。
- 已验证码错误一律 400（不透传 `verify_password` 的 401），避免前端 `401 → 清 token + 跳登录` 打断安全设置或第二步。

### 51.4 验收与反向

- 单测：RFC 6238 SHA1 六组向量、Base32 往返、±1 窗口边界；challenge 不能当会话 token、会话 token 不能当 challenge。
- 真 PG：setup/activate/status 往返、pending 过期、`consume_totp_step` 单调且并发恰一成功、管理员 reset 后免码登录、跨租户 404/403。
- 反向：删除 login 的 `totp_enabled` 分支 ⇒ 两阶段用例变红；challenge 改用主签名域且不校验 purpose ⇒ 双向拒收用例变红；去掉 `consume_totp_step` 条件 ⇒ 重放用例变红；验证码错误改 401 ⇒ 400 用例变红；删除 setup 密码校验 ⇒ `setup_requires_password` 变红；删除 reset 的 `tenant_id` 条件 ⇒ 跨租户用例变红；轮换不覆盖 `totp_secret_enc` ⇒ 轮换用例变红。

## 52. 数据源 schema 元数据（2026-11-30 冻结，additive）

> 用途：SQL 编辑器列级补全。只返回「schema / 表 / 列」的只读元数据，**不返回行数据、不执行 SQL、不写审计**。

### 52.1 端点

`GET /api/v1/datasources/{id}/schema`

Query：

| 参数 | 语义 |
|---|---|
| `schema` | 可选；省略 = 数据源默认 schema（`allowed_schemas` 第一个，或适配器的默认 schema） |
| `cursor` | 可选；上一页最后一张表名（keyset，按表名升序） |
| `limit` | 可选；默认 **100**，范围 **1..=200** |
| `tables` | 可选；逗号分隔的表名，仅返回这些表（最多 100 个；用于 SQL 编辑器按需加载 FROM/JOIN 引用的表） |

权限：`datasource:read` **且** 该数据源在调用者授权范围内（显式 `datasource` grant 拒绝 ⇒ 403）。跨租户 / 未知 id ⇒ **404**（不泄露存在性）。数据源连接池未就绪 ⇒ **500**（前端补全降级，不影响编辑器输入）。

成功 `data`：

```json
{
  "schema": "public",
  "tables": [
    {
      "name": "users",
      "columns": [
        { "name": "id", "data_type": "int4" },
        { "name": "email", "data_type": "text" }
      ]
    }
  ],
  "truncated": false,
  "next_cursor": null
}
```

- `tables` 按表名升序；`columns` 只含 `name` / `data_type`（不返回注释、默认值、索引、行数）。
- `truncated=true` 时 `next_cursor` 为当前页最后一张表名；客户端用 `cursor=<next_cursor>` 取下一页。
- `schema` 是**实际解析后**的 schema（省略参数时由服务端决定）。
- `missing_schema` / 非法参数 ⇒ **400**；适配器错误 ⇒ **500**。

### 52.2 缓存

- 进程内缓存，键 `(tenant_id, datasource_id, schema, cursor, limit, tables)`，TTL **300s**；命中不触库。
- 仅缓存成功响应；错误不缓存。DDL 变更最多 300s 后生效（编辑器补全可接受；需要即时结果可用 `/datasources/{id}/test` 或重开面板）。
- 缓存按进程隔离（多副本各自维护），key 含租户，不跨租户共享。

### 52.3 兼容性

- 纯新增端点；不改既有 DTO、错误码、MCP 工具与权限矩阵；无迁移、无配置项。
- 前端仅在 SQL 编辑器打开时按需调用；失败时退回 `db://<ds>/tables` 表名补全（§15.3）。

### 52.4 验收与反向

- 真 PG/SQLite：默认 schema 解析、列名/类型、`limit=1` 的 `truncated` 与 `next_cursor` 翻页、`tables=` 过滤只返回指定表。
- 跨租户 id ⇒ 404；显式 `datasource` grant 拒绝 ⇒ 403；无池 ⇒ 500；`missing_schema` ⇒ 400。
- 反向：去掉 `tenant_id` 条件或数据源级授权 ⇒ 跨租户/403 用例变红；去掉 `truncated` 计算 ⇒ 翻页用例变红。

## 53. 数据源表名目录（2026-11-30 冻结，additive）

> 用途：SQL 编辑器表名补全。只返回 schema / 表名，**不返回列、不读行、不执行 SQL**。

### 53.1 端点

`GET /api/v1/datasources/{id}/tables`

- 权限：`datasource:read` **且** 数据源在调用者授权范围内（拒绝 403）；跨租户 / 未知 id ⇒ 404；连接池未就绪 ⇒ 500。
- 成功 `data`：

```json
{
  "schemas": ["public", "sales"],
  "tables": [
    { "schema": "public", "name": "users" },
    { "schema": "sales", "name": "orders" }
  ],
  "truncated": false
}
```

- 覆盖**所有可见 schema**；`tables` 按 `(schema, name)` 升序。
- 上限：最多 **100** 个 schema / **2,000** 张表；超出时 `truncated=true` 并截断。
- 单个 schema 不可读时跳过该 schema（不使整个目录失败）。
- 无列信息；列仍由 §52 按需获取。

### 53.2 缓存

- 进程内缓存，键 `(tenant_id, datasource_id)`，TTL **300s**；仅缓存成功响应。
- 与 §52 独立缓存；DDL 变更最多 300s 后生效。

### 53.3 兼容性

- 纯新增端点；不改既有 DTO / 错误码 / 权限矩阵；无迁移、无配置项。
- 前端用于表名补全；§52 继续用于 FROM/JOIN 引用表的列按需加载。

### 53.4 验收与反向

- 真 PG/SQLite：返回默认与非默认 schema 的表；`tables` 排序稳定；截断上限生效。
- 跨租户 404、无授权 403、无池 500。
- 反向：删除 schema 循环中的非默认 schema ⇒ 非默认表名消失；去掉 tenant/授权条件 ⇒ 跨租户用例变红。

## 54. 数据源文档（2026-11-30 冻结，additive）

> 用途：把数据源元数据整理成可审核、可发布、可由 MCP 复用的文档。**P1 只实现确定性生成**（不调用模型）；AI 增强是后续 additive 扩展，不改变本节状态机、权限与发布语义。
> 计划书：`docs/datasource-ai-assist-plan.md`。本节只冻结形状与语义，实现按 P1 切片推进。

### 54.1 存储与状态机

迁移 `023_datasource_docs.sql`：

```sql
CREATE TABLE datasource_doc_revisions (
    id                 TEXT PRIMARY KEY,
    tenant_id          TEXT NOT NULL,
    datasource_id      TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('generating','draft','published','archived','failed')),
    source_fingerprint TEXT NOT NULL,
    overview_md        TEXT NOT NULL DEFAULT '',
    table_count        INTEGER NOT NULL DEFAULT 0,
    truncated          BOOLEAN NOT NULL DEFAULT FALSE,
    generator          TEXT NOT NULL CHECK (generator IN ('deterministic','ai')),
    model              TEXT,
    prompt_version     TEXT,
    error              TEXT,
    created_by         TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    published_at       TIMESTAMPTZ,
    published_by       TEXT
);

CREATE INDEX datasource_doc_revisions_lookup
    ON datasource_doc_revisions (tenant_id, datasource_id, created_at DESC);

CREATE UNIQUE INDEX datasource_doc_one_published
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'published';

CREATE UNIQUE INDEX datasource_doc_one_generating
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'generating';

CREATE TABLE datasource_doc_tables (
    revision_id TEXT NOT NULL REFERENCES datasource_doc_revisions(id) ON DELETE CASCADE,
    schema_name TEXT NOT NULL,
    table_name  TEXT NOT NULL,
    table_type  TEXT,
    summary     TEXT NOT NULL DEFAULT '',
    content_md  TEXT NOT NULL,
    PRIMARY KEY (revision_id, schema_name, table_name)
);
```

- `schema_name` 用空串表示「无 schema / 默认 schema」，不允许 NULL。
- `generator`：P1 只写 `deterministic`；`ai` 预留给后续 AI 增强。
- 状态迁移：
  - `generating → draft | failed`
  - `draft → published | archived`
  - `published → archived`（仅在同一数据源发布新版本时，事务内自动发生；`archive` 端点不允许直接归档当前 published）
  - `failed → archived`（清理）
- 同一数据源最多一个 `published`、一个 `generating`；由上面的 partial unique index 保证。
- 发布版本不可编辑；编辑已发布文档必须先基于它生成/复制新草稿，P1 不提供复制端点。
- 文档只存元数据与人工编辑文本；**不得存行数据、样例值、连接串、凭证或模型 Key**。

### 54.2 端点

基路径：`/api/v1/datasources/{id}/docs`。

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| GET | `/docs` | `datasource:read` + 数据源 grant | 已发布版本摘要 + 最近版本摘要 + 持久化 stale |
| POST | `/docs/generate` | `datasource:write` + 数据源 grant | `202 {revision_id,status:"generating"}`；后台确定性生成 |
| GET | `/docs/revisions/{revision_id}` | `datasource:read` + 数据源 grant | 版本元数据 + 全部表摘要（不含正文） |
| GET | `/docs/revisions/{revision_id}/tables/{schema}/{table}` | `datasource:read` + 数据源 grant | 单表正文 |
| PUT | `/docs/revisions/{revision_id}/tables/{schema}/{table}` | `datasource:write` + 数据源 grant | 仅 `draft` 可改；body `{content_md}` |
| POST | `/docs/revisions/{revision_id}/publish` | `datasource:write` + 数据源 grant | 仅 `draft`；旧 published 自动 archived |
| POST | `/docs/revisions/{revision_id}/archive` | `datasource:write` + 数据源 grant | 仅 `draft` / `failed`；published ⇒ 409 |
| POST | `/docs/check` | `datasource:read` + 数据源 grant | 重新采集当前元数据并计算指纹；不创建版本 |

`GET /docs` 成功 `data`：

```json
{
  "published": {
    "revision_id": "rev-1",
    "status": "published",
    "generator": "deterministic",
    "table_count": 12,
    "truncated": false,
    "created_at": "2026-11-30T08:00:00Z",
    "published_at": "2026-11-30T08:05:00Z"
  },
  "latest": {
    "revision_id": "rev-2",
    "status": "draft",
    "generator": "deterministic",
    "table_count": 12,
    "truncated": false,
    "created_at": "2026-11-30T09:00:00Z",
    "published_at": null,
    "error": null
  },
  "stale": true
}
```

- `published` / `latest` 无记录时为 `null`；`latest` 按 `created_at DESC, id DESC` 取最近一版（任意状态）。
- `stale` 是**持久化比较**：存在 `published`，且 `latest` 不是它本身、`latest.source_fingerprint != published.source_fingerprint` 时为 `true`；否则 `false`。它不声称反映「尚未生成过的表结构变化」——需要实时判断时调用 `POST /docs/check`。
- 摘要不返回 `overview_md` 和表正文，避免列表接口过大。

`GET /docs/revisions/{revision_id}` 成功 `data`：

```json
{
  "revision_id": "rev-2",
  "status": "draft",
  "generator": "deterministic",
  "source_fingerprint": "sha256:...",
  "overview_md": "# Data source ...",
  "table_count": 2,
  "truncated": false,
  "model": null,
  "prompt_version": null,
  "error": null,
  "created_at": "2026-11-30T09:00:00Z",
  "published_at": null,
  "tables": [
    { "schema": "public", "table": "users", "table_type": "BASE TABLE", "summary": "users: 6 columns" }
  ]
}
```

- `tables` 按 `(schema, table)` 升序，最多 2,000 条；只含摘要，不放大正文。
- `GET .../tables/{schema}/{table}` 返回 `{schema,table,content_md}`；`schema` 段为空时用 `_` 表示（例如 `/_/users` 表示无 schema 的 `users`）。
- `PUT .../tables/{schema}/{table}` body `{ "content_md": "..." }`：trim 后非空、≤16 KiB；非 `draft` ⇒ 409；表不存在 ⇒ 404。
- 发布成功返回 `GET /docs/revisions/{revision_id}` 同形状（`status=published`）。

`POST /docs/check` 成功 `data`：

```json
{
  "stale": true,
  "current_fingerprint": "sha256:...",
  "published_fingerprint": "sha256:..."
}
```

- 无 `published` 时 `stale=true`、`published_fingerprint=null`。
- 采集失败（无池、适配器错误）⇒ 500；跨租户/未知源 ⇒ 404。

### 54.3 生成语义与上限

`POST /docs/generate` body（均可选）：

```json
{ "schemas": ["public"], "tables": ["users", "orders"] }
```

- `schemas`：trim、去重、最多 100；省略 = 全部可见 schema。
- `tables`：trim、去重、最多 2,000；在所选 schema 内按表名过滤；省略 = 全部表。
- 生成范围共用的硬上限：最多 **100 schema / 2,000 张表**；超出置 `truncated=true` 并停止继续采集。
- `schemas` / `tables` 有值但最终没有匹配到任何表 ⇒ **400 `no tables matched`**，不创建版本。
- 生成只调用 `list_schemas` / `inspect_metadata`（内部 `list_tables` + `describe_table`），不执行 SQL、不读行、不采样。
- 任一 schema / 表采集失败 ⇒ 该版本 `failed`，`error` 记录简要原因；不落半成品 `draft`。
- 后台任务在返回 `202` 后运行；同一数据源已有 `generating` ⇒ 409。进程重启后，启动 sweeper 将超过 **30 分钟**仍为 `generating` 的版本标为 `failed`，`error = "generation interrupted"`。
- `source_fingerprint` 对以下内容排序后做 SHA-256：schema、表名、表类型、列名、类型、可空、默认值、主键、列注释、索引、外键；**不纳入** `estimated_rows` 等易变统计。
- 确定性文档必须包含：数据源概览、每张表的限定名、表类型、估算行数（有则展示）、列（名称/类型/可空/默认值/注释）、主键、索引、外键。正文格式由实现决定，但不得包含行数据。

### 54.4 授权与错误

- 所有端点先判租户归属（跨租户 / 未知数据源 ⇒ **404**），再判 `datasource` grant（拒绝 ⇒ **403**），再判操作权限（`datasource:read` / `datasource:write`）。
- 数据源连接池未就绪：生成 / check ⇒ **500**；读取已存文档不依赖连接池，仍可 200。
- 版本不存在或不属于该数据源/租户 ⇒ **404**。
- 状态不允许的操作（编辑非 draft、归档 published、发布非 draft）⇒ **409**。
- 同源已有 `generating` ⇒ **409**。
- 请求范围无效（空匹配、超长正文、非法 schema/table 名）⇒ **400**。
- 写入成功后记录 `AdminChangeRepo`：`datasource.docs.generate` / `datasource.docs.publish` / `datasource.docs.archive` / `datasource.docs.edit`；只记录版本 id、表数、状态，不记录文档正文。

### 54.5 兼容性

- 纯新增表、端点与 DTO；不改现有数据源 CRUD、§52/§53、MCP tools、掩码与执行路径。
- 无文档时所有旧行为不变；`GET /docs` 返回 `published=null, latest=null, stale=false`。
- MCP 资源暴露在后续 P2 追加；P1 只提供管理 API，草稿不会出现在任何 MCP 视图中。
- 不新增配置项；P1 不调用模型。

### 54.6 验收与反向

- 真 PG16：SQLite/PG 数据源生成 → 轮询至 `draft` → 表摘要/正文存在 → 编辑 → 发布 → 旧 published 归档；`GET /docs` 返回新 published。
- 真 PG16：`schemas` / `tables` 过滤只生成指定范围；空匹配 ⇒ 400；超过 2,000 表 ⇒ `truncated=true`。
- 真 PG16：同源并发生成 ⇒ 第二个 409；`failed` 版本可归档；`published` 直接归档 ⇒ 409。
- 跨租户 ⇒ 404；显式数据源 grant 拒绝 ⇒ 403；无池生成 ⇒ 500；读取已存文档不受无池影响。
- `POST /docs/check`：发布后改表结构 ⇒ `stale=true`；未改结构 ⇒ `false`。
- 反向：
  - 去掉 `tenant_id` 条件 ⇒ 跨租户用例变红。
  - 去掉 `data source grant` 校验 ⇒ 403 用例变红。
  - 发布时不把旧 published 归档 ⇒ 唯一 published 用例变红。
  - 去掉 `status='draft'` 条件 ⇒ 编辑/发布已归档版本用例变红。
  - 去掉 `one_generating` 唯一约束或 409 映射 ⇒ 并发生成用例变红。
  - 生成时写入半成品 draft ⇒ 采集失败用例变红。

### 54.7 MCP 文档资源（2026-11-30 冻结，P2 additive）

在 §12 / §12.1 的资源集上追加两条只读资源；既有 `schemas` / `tables` / DDL 资源不变。

| URI | mimeType | 内容 |
|---|---|---|
| `db://<ds>/docs` | `application/json` | **已发布**文档索引 |
| `db://<ds>/table/<schema>/<table>/doc` | `text/markdown` | 该表的**已发布**正文；作为 resource template 暴露 |

`resources/read` 成功 `db://<ds>/docs` 的 `text`：

```json
{
  "revision_id": "rev-1",
  "generated_at": "2026-11-30T08:00:00Z",
  "stale": false,
  "overview_md": "# Data source ...",
  "tables": [
    {
      "schema": "public",
      "table": "users",
      "table_type": "BASE TABLE",
      "summary": "public.users: 6 columns",
      "uri": "db://<ds>/table/public/users/doc"
    }
  ]
}
```

- `stale` 的持久化语义同 §54.2：存在更晚的修订且指纹与 published 不同时为 `true`；不实时探测 schema。
- 表级 URI 的 `schema` 段为空时用 `_`（同 §54.2 的管理 API）。
- 只返回 `status='published'` 的修订；`generating` / `draft` / `failed` / `archived` **永不暴露**。
- 无已发布文档：`db://<ds>/docs` ⇒ **404**；表不在该已发布修订中 ⇒ **404**。
- 授权：先判租户归属（跨租户 404），再判数据源 grant（拒绝 403），再判 `datasource:read`（拒绝 403）；与 §12.1 资源规则一致。
- 列表语义：配置了文档查询能力的进程对每个可见数据源列出 `db://<ds>/docs` 与表级 doc 模板；没有文档时读取返回 404。未配置文档查询能力（例如单测中的裸 catalog）不列出这两条资源，读取按未知 URI 404。
- 不新增 MCP tool；生成/编辑/发布仍只在管理 API。
- 兼容性：纯加法；不影响既有资源、prompt、工具、授权词表。MCP 与 REST 镜像（`GET /api/v1/mcp/resources`、`POST /api/v1/mcp/resources/read`）同源。
- 反向：去掉 `status='published'` 过滤 ⇒ 草稿可见用例变红；去掉 tenant 条件 ⇒ 跨租户 404 用例变红；去掉数据源 grant ⇒ 403 用例变红。

## 55. 敏感字段掩码建议（2026-12-01 冻结，additive）

> P3 只做**确定性规则**，不调用模型。目标是减少手工逐列配置，但**默认只建议、不自动应用**；只有显式 `apply` 才写 `column_masks`。计划书：`docs/datasource-ai-assist-plan.md`。

### 55.1 端点

基路径：`/api/v1/datasources/{id}/mask-suggestions`。

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| POST | `/mask-suggestions` | `datasource:read` + 数据源 grant | 扫描元数据并返回建议；**只读**，不写库、不写审计 |
| POST | `/mask-suggestions/apply` | `datasource:write` + 数据源 grant | 把选中建议**合并**进该数据源本地 `column_masks`；写审计 |

`POST /mask-suggestions` body（均可选）：

```json
{ "schemas": ["public"], "tables": ["users"] }
```

- `schemas` / `tables` 语义与 §54.3 相同：trim、去重、最多 100 / 2,000；在所选 schema 内按表名过滤。
- 只读元数据（`list_schemas` / `inspect_metadata`），不执行 SQL、不读行、不采样。
- 匹配到 0 张表 ⇒ **400 `no tables matched`**。

成功 `data`：

```json
{
  "items": [
    {
      "column": "email",
      "occurrences": [
        { "schema": "public", "table": "users", "data_type": "text", "comment": "用户邮箱" }
      ],
      "suggested_strategy": "partial",
      "current_strategy": null,
      "confidence": "high",
      "source": "rule",
      "reason": "column name matches email",
      "conflict": false
    }
  ],
  "truncated": false
}
```

- `column` 统一小写；**按列名聚合**（掩码本身按列名生效，§25.1）。
- `occurrences` 列出同名列出现的位置；最多保留 100 条/列。
- `suggested_strategy`：`full` / `partial` / `null`；同一列多条命中取最强：`null > full > partial`。
- `current_strategy`：该列的**生效策略**（策略集 + 本地覆盖，§37.3），无则 `null`。
- `confidence`：`high` / `medium`；`source`：P3 固定 `rule`。
- `conflict=true`：同一列名在不同位置命中了**不同**建议策略（例如一处像身份证、一处像普通编码）。
- 上限：最多返回 **500** 条建议；扫描列数最多 **20,000**；超出 `truncated=true` 并停止。

### 55.2 规则与聚合语义（P3）

- 输入：列名、列注释、数据类型、是否主键；**不读取行值**。
- 名称匹配按 token/词边界，不做任意子串匹配：`token_count` 不因含 `token` 被判为秘密；`username` 不因含 `name` 被判为姓名。
- 规则至少覆盖：
  - 秘密类：`password` / `passwd` / `pwd` / `secret` / `credential`、`api_key` / `access_key` / `private_key`、独立 `token` → `null`，高置信。
  - 证件/账户类：`id_card` / `id_no` / `ssn` / `passport` / `bank_card` / `card_no` / `cvv` → `null`，高置信。
  - 联系方式：`email` / `mail` / `phone` / `mobile` / `tel` → `partial`，高置信。
  - 姓名/地址：`full_name` / `real_name` / `address` / `street` → `partial`，中置信。
  - 出生日期：`birthday` / `birth_date` / `date_of_birth` → `partial`，中置信。
  - 列注释命中「密码/身份证/银行卡/手机号/邮箱/姓名/地址/生日」等中英文关键词时按对应类别建议。
- 主键默认不产生建议；若主键列注释明确命中上述关键词，仍可建议。
- 同一列同一类别重复命中只保留一条理由；`reason` 只含规则说明，不包含行数据。
- 聚合后按列名升序返回。

### 55.3 应用语义

`POST /mask-suggestions/apply` body：

```json
{ "items": [ { "column": "email", "strategy": "partial" } ] }
```

- `column` trim + 小写后非空；`strategy` 必须是 `full/partial/null`；大小写重复 / 非法策略 / 空 items ⇒ **400**。
- 只写数据源本地 `column_masks`：先读现有本地集合，选中的列覆盖，未选中的保持；**不修改任何 `mask_policies`**。
- 写入成功后立即生效（下一次工具调用按新掩码返回），并记录 `admin_changes` 动作 `datasource.mask_suggestions.apply`；审计只含列名、策略、数量，不含数据值。
- 返回最新本地掩码列表（同 §25.3 形状 `{items:[{column,strategy}]}`）。
- **默认不自动应用**：`POST /mask-suggestions` 本身绝不写 `column_masks`。

### 55.4 授权与错误

- 先判租户归属（跨租户 / 未知数据源 ⇒ 404），再判数据源 grant（拒绝 ⇒ 403），再判 `datasource:read` / `datasource:write`。
- 无连接池 / 适配器错误 ⇒ 500；非法参数 / 空匹配 ⇒ 400；非法策略 / 重复列 ⇒ 400。
- 范围超限按 §54.3 的上限截断；建议条数/扫描列数超限置 `truncated=true`。
- 兼容性：纯新增端点与 DTO；不改 §25/§37 的存储、生效链路与既有 API；无迁移、无配置、无新授权词。
- 反向：
  - 建议接口写入 `column_masks` ⇒ “建议不写库”用例变红。
  - 应用时整体替换而非合并 ⇒ “未选中现有掩码保留”用例变红。
  - 去掉列名聚合 ⇒ 同名列影响范围用例变红。
  - 去掉 tenant / 数据源 grant 条件 ⇒ 跨租户 404 / 403 用例变红。
  - 接受未知策略 ⇒ 非法策略 400 用例变红。

## 56. AI 增强（2026-12-01 冻结，additive）

> P4 只做**可选增强**：确定性文档与规则建议始终是基线；AI 默认关闭，失败只降级不回滚，且不改变 P1–P3 的人工审核/发布/应用语义。

### 56.1 配置

平台级环境变量（第一版不支持租户自定义 URL）：

| 变量 | 语义 |
|---|---|
| `PLATFORM_AI_ENABLED` | `1/true` 才启用；缺省关闭 |
| `PLATFORM_AI_BASE_URL` | OpenAI-compatible base URL，例如 `http://127.0.0.1:8080/v1` |
| `PLATFORM_AI_MODEL` | 模型名 |
| `PLATFORM_AI_API_KEY` | Bearer token；仅 env，不入库、不回显、不写日志 |
| `PLATFORM_AI_TIMEOUT_SECS` | 单次请求超时，缺省 60，范围 1..=300 |
| `PLATFORM_AI_MAX_TABLES_PER_RUN` | 单次 AI 批量表数，缺省 50，范围 1..=200 |
| `PLATFORM_AI_MAX_INPUT_CHARS` | 单次提示元数据字符上限，缺省 200,000 |

- 未启用 / 缺少 URL/模型/Key ⇒ 视为未配置。`use_ai=true` 的请求返回 **409 `ai_not_configured`**，不会静默降级成“调用成功”。
- 只允许 `PLATFORM_AI_BASE_URL` 指向部署方配置的端点；请求体不包含行数据、凭证、连接串或模型 Key。
- 不记录 prompt/response 正文；只记录模型名、耗时、结果状态。

### 56.2 文档生成

`POST /datasources/{id}/docs/generate` body 增加可选字段：

```json
{ "schemas": ["public"], "tables": ["users"], "use_ai": true }
```

- 缺省 `use_ai=false`，行为与 §54 完全一致；确定性生成不调用模型。
- `use_ai=true`：
  - 先做确定性骨架；再按表分批请求模型补充「用途 / 关键字段 / 注意事项」。
  - 成功：修订 `generator='ai'`，`model` 为配置的模型名，`prompt_version` 固化为 `docs-v1`；AI 文本追加到表文档的独立小节，仍可人工编辑。
  - 失败（超时 / HTTP 错误 / 非 JSON / 字段非法）：仍落确定性 `draft`，`generator='deterministic'`，`error` 取稳定值 `ai_timeout` / `ai_http_error` / `ai_invalid_response`；不得把整次生成标成 failed。
  - AI 输出无法对应到本次表集合的条目直接丢弃；文本长度受 §54 单表/概览上限约束。
- 模型输入只含本次范围内的 schema/表/列/类型/注释/主键/索引/外键；不读行、不采样。

### 56.3 掩码建议

`POST /datasources/{id}/mask-suggestions` body 增加可选字段 `use_ai`（缺省 false）。

- `use_ai=false`：行为与 §55 完全一致，不调用模型。
- `use_ai=true`：
  - 规则结果始终保留；只对规则未命中的非主键列请求模型判断。
  - 模型输出必须是严格 JSON；`strategy` 只接受 `full/partial/null`，`confidence` 最高只能记为 `medium`，`source='ai'`；无法解析的条目丢弃。
  - 与规则结果按列名合并：已有规则建议不被 AI 覆盖；AI 只补充新列。
  - 返回新增可选字段 `ai_error`（成功或未启用时为 `null`）：模型超时/HTTP 错误/非法 JSON 时给出稳定值，规则结果仍以 200 返回。
  - AI 结果**绝不自动应用**；仍必须走 §55.3 的显式 `apply`。
- 模型输入只含列名、类型、注释、所属表；不读行、不采样。

### 56.4 兼容性与反向

- 纯加法：`use_ai` 缺省 false，响应只新增可空 `ai_error`；不改 §54/§55 的确定性语义、权限、发布/应用流程。
- 不新增数据库迁移；不新增授权词；AI 不是执行路径，不能生成/执行 SQL。
- 反向：
  - `use_ai=false` 仍调用模型 ⇒ “禁用 AI 不发请求”用例变红。
  - AI 失败时把整次文档生成标 failed ⇒ “失败仍落确定性 draft”用例变红。
  - AI 覆盖规则建议或自动应用 ⇒ “规则优先 / 不自动写库”用例变红。
  - 未配置时静默成功 ⇒ `use_ai=true` 的 409 用例变红。
  - 接受非法策略/非 JSON ⇒ “非法输出被丢弃”用例变红。

## 57. AI 会话工作台（2026-12-01 冻结，additive）

> 来源：Issue #359 第 2 条 / `docs/issue-359-new-features-plan.md §3`。目标：多轮会话、上下文可见可编辑、提示词可复用、工具调用透明；**AI 不持有权限**，所有工具调用以调用者身份走既有授权与租户边界。

### 57.1 开关与兼容

- 部署开关 `ai.session_enabled`（YAML）/ `PLATFORM_AI_SESSION_ENABLED`，缺省 **false**；关闭时 `/api/v1/ai/*` 一律 **404**（不暴露存在性）。
- 复用 §56 的模型配置；模型未配置 ⇒ **409**，消息以 `ai_not_configured` 开头。
- `ai.allow_data_tools`（/ `PLATFORM_AI_ALLOW_DATA_TOOLS`）缺省 **false**：默认只允许元数据类工具进入 AI 工具集（§57.5）。
- `ai.allow_write_tools`（/ `PLATFORM_AI_ALLOW_WRITE_TOOLS`）缺省 **false**：仅在与消息 `approve_write_tools=true` 同时成立时才向模型暴露写工具（§57.5.1）。
- `ai.reasoning_effort`（/ `PLATFORM_AI_REASONING_EFFORT`，可选 `low|medium|high|minimal`）：透传为请求体 `reasoning_effort`，供推理模型使用（2026-12-01 增补）。
- `ai.send_temperature`（/ `PLATFORM_AI_SEND_TEMPERATURE`，缺省 **true**）：false 时**不发送** `temperature`，供拒绝该参数 / 只接受默认温度的推理模型使用（2026-12-01 增补）。
- **不新增 §45.2 业务码**：本节错误沿用 §56 的「HTTP 状态 + 稳定消息前缀」口径（`ai_session_disabled` / `ai_session_not_found` / `ai_session_limit_reached` / `ai_context_too_large` / `ai_data_tools_disabled` / `ai_prompt_template_builtin`），待结构化错误码统一迁移时再登记。
- §56 的 `use_ai=true` 单次增强**逐字节不变**；本特性纯新增。

### 57.2 存储（迁移 `024_ai_sessions.sql`）

```sql
CREATE TABLE ai_sessions (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    user_id    TEXT NOT NULL,
    title      TEXT NOT NULL DEFAULT '',
    context    JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ai_sessions_tenant_user ON ai_sessions(tenant_id, user_id, updated_at DESC);

CREATE TABLE ai_messages (
    session_id   TEXT NOT NULL REFERENCES ai_sessions(id) ON DELETE CASCADE,
    seq          BIGINT NOT NULL,
    role         TEXT NOT NULL CHECK (role IN ('user','assistant')),
    content      TEXT NOT NULL DEFAULT '',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (session_id, seq)
);

CREATE TABLE ai_tool_calls (
    session_id   TEXT NOT NULL REFERENCES ai_sessions(id) ON DELETE CASCADE,
    message_seq  BIGINT NOT NULL,
    call_index   INT NOT NULL,
    tool_name    TEXT NOT NULL,
    arguments    JSONB NOT NULL DEFAULT '{}'::jsonb,
    status       TEXT NOT NULL CHECK (status IN ('ok','error','denied')),
    result_excerpt TEXT,
    error        TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (session_id, message_seq, call_index)
);

CREATE TABLE ai_prompt_templates (
    id            TEXT PRIMARY KEY,
    tenant_id     TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    system_prompt TEXT NOT NULL,
    version       INT NOT NULL DEFAULT 1,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, name)
);
```

- **会话归属**：`user_id` = 创建者；同租户其他用户与管理员**不可见**（404）。租户删除级联。
- **正文口径**：只存用户输入与助手最终回复；模型请求体、工具原始结果**不落库**；`ai_tool_calls` 存参数与 ≤4096 字符摘要。
- `context` 保存最近一次上下文选择（元数据范围），供 UI 回显与复现。

### 57.3 端点

| 方法 | 路径 | 权限 | 语义 |
|---|---|---|---|
| GET | `/api/v1/ai/sessions` | `tool:call` | 仅本人会话；`{items:[{id,title,created_at,updated_at}]}`，最多 100 条 |
| POST | `/api/v1/ai/sessions` | `tool:call` | `{title?, context}` → `201 {id}` |
| GET | `/api/v1/ai/sessions/{id}` | `tool:call` | 含 `context` 与 `messages`（工具调用摘要内联） |
| DELETE | `/api/v1/ai/sessions/{id}` | `tool:call` | `204`；不存在 / 他人 / 跨租户 **404** |
| POST | `/api/v1/ai/sessions/{id}/messages` | `tool:call` | `{content, prompt_template_id?, use_tools?}`；返回 **SSE**（§57.4） |
| GET | `/api/v1/ai/prompt-templates` | `settings:manage` | 内置模板 + 本租户模板 |
| POST | `/api/v1/ai/prompt-templates` | `settings:manage` | `{name, system_prompt}` → `201` |
| PUT | `/api/v1/ai/prompt-templates/{id}` | `settings:manage` | 整体替换（`version+1`）；内置模板 **409 `ai_prompt_template_builtin`** |
| DELETE | `/api/v1/ai/prompt-templates/{id}` | `settings:manage` | `204`；内置模板 **409** |

- `context` 形状：`{datasource_ids: string[], tables: [{schema, table}], doc_revision_ids?: string[]}`；每次请求前校验调用者仍可见（跨租户 / 无授权 ⇒ 404 / 403）。
- 限额：每用户 50 个会话（超限 409 `ai_session_limit_reached`）；每会话 200 条消息（409）；上下文表 ≤ 50（400 `ai_context_too_large`）；单条输入 ≤ `PLATFORM_AI_MAX_INPUT_CHARS`。
- 提示词模板：内置（代码内置、只读）`default` / `schema-review`；租户模板同租户唯一（409 `conflict`）；模板**只影响 system prompt**，不能覆盖上下文注入与工具策略。

### 57.4 消息与 SSE

- 入参：`{content, prompt_template_id?, use_tools?, approve_write_tools?}`；`approve_write_tools` 语义见 §57.5.1（缺省 false）。
- 事件流 `text/event-stream`；每 15s 发送 `: ping` 注释心跳。事件：

| event | data |
|---|---|
| `delta` | `{text}`（增量文本） |
| `reasoning` | `{text}`（推理模型的思维链增量；**仅展示、不落库**；未返回思考字段的模型不会出现该事件） |
| `tool_call` | `{call_index, tool, arguments}` |
| `tool_result` | `{call_index, status: ok\|error\|denied, error?}` |
| `error` | `{code, message}` |
| `done` | `{message_seq, duration_ms, tool_calls}` |

- 流程：写用户消息 → 组装上下文 + system prompt → 调模型（OpenAI tools 协议）→ 工具调用由服务端执行 → 结果回填 → 继续生成；单轮最多 **8** 次工具调用，总时长受 `PLATFORM_AI_TIMEOUT_SECS` 约束。
- 失败语义：流中断 / 超时 / 模型错误 ⇒ 发送 `error` 并结束；**保留用户消息，不写助手消息**（客户端可重试）；工具被拒（403）以 `tool_result(status=denied)` 呈现给模型并计数，不中断会话。
- **推理内容（2026-12-01 增补，additive）**：provider 的 `delta.reasoning_content`（DeepSeek）或 `delta.reasoning`（OpenRouter 等）以 `reasoning` 事件透传，仅用于 UI 展示；**不写入 `ai_messages`**，历史回放时不会出现。旧客户端忽略该事件即可。

### 57.5 工具集与安全

- **默认（`allow_data_tools=false`）工具集**：`<ds>_list_schemas`、`list_tables`、`describe_table`、`inspect_metadata`、`schema_snapshot`、`search_schema`（仅元数据）；`db://<ds>/docs` 作为上下文资源注入，不作为工具。
- 开启 `ai.allow_data_tools=true` 且会话请求 `use_tools` 时，额外开放 `execute_query` / `sample_data`。
- **写工具（`execute_statement`）默认永不开放**；仅当部署开启 `ai.allow_write_tools=true` **且**本次消息显式 `approve_write_tools=true` 时才可能进入工具集，且执行前仍受 §20 四重门复核——见 §57.5.1。

#### 57.5.1 写工具审批（2026-12-01 增补，additive）

1. **两层开关 + 运行时四重门**：`ai.allow_write_tools`（部署，缺省 false）与消息体 `approve_write_tools`（缺省 false）**同时为 true** 才把 `<ds>_execute_statement` 加入工具集；执行时仍逐一复核 §20 四重门（`mcp.privileged_write_enabled` → 数据源 `write_enabled && !readonly` → 调用者 `db:write` → 该工具策略显式 `enabled`）。任一门不满足 ⇒ 工具不出现在列表（直调按既有 404/403 语义失败）。
2. **前端审批**：勾选「允许写操作（危险）」后，前端必须在发送前弹出**危险确认**；用户确认后才携带 `approve_write_tools=true`。取消则不发请求。前端不得默认勾选。
3. **审计与上限**：写工具调用与只读工具走同一条 `McpRouter` 审计（逐语句）；`result_excerpt` 截断规则不变；单条消息工具调用总数仍 ≤8（含写）。
4. **兼容性**：默认全关，行为与 §57 冻结版逐字节一致；新字段为可选加法。
5. **反向用例**：只开部署开关不传 `approve_write_tools` ⇒ 工具不可见；只传消息开关但部署关闭 ⇒ 工具不可见；四重门任一关闭 ⇒ 工具不可见/直调失败；前端取消确认仍发请求 ⇒ 用例变红。
- 工具执行一律走 `McpRouter`（§18.1 授权顺序）：租户硬边界、grant、QPS、daily_quota、审计全部沿用；**禁止服务账号或权限提升**。
- 工具结果喂回模型前：按 §25/§37 生效掩码处理、按 §19.1 截断；`result_excerpt` 仅前 4096 字符。
- 模型输入默认只含元数据（表/列/类型/注释/已发布文档正文）；不读行、不采样（除非显式 data tools）；凭证、密钥、SQL 全文（若含敏感值）不得进入 prompt / 日志。

### 57.6 可观测

- 指标：`platform_ai_messages_total{outcome}`、`platform_ai_tool_calls_total{tool,outcome}`、`platform_ai_message_seconds`。
- 工具调用沿用 `audit_logs` 审计（含 denied）；会话创建 / 删除**不写** `admin_changes`（避免污染可回滚语义）。

### 57.7 非目标

- 会话分享 / 跨用户协作、RAG 向量检索、多模型路由、语音、模型请求与响应正文留档（后续可加配置）。

### 57.8 验收与反向

- 开关关闭 ⇒ `/api/v1/ai/*` 全 404；打开但模型未配置 ⇒ 409 `ai_not_configured`。
- 他人 / 跨租户会话 ⇒ 404；超会话/消息/上下文上限 ⇒ 409/409/400。
- 默认工具集**不含** `execute_query` / `sample_data` / `execute_statement`；`allow_data_tools=false` 时模型不可见数据工具。
- viewer 调用未授权数据源工具 ⇒ 403 + 审计 `denied`；AI 不获得额外权限。
- 反向：把工具执行改走服务账号 ⇒ 越权用例变红；默认工具集加入 `execute_query` ⇒ 禁止用例变红；关闭开关仍可访问 ⇒ 404 用例变红。
- 写工具（§57.5.1）：仅开部署开关不传 `approve_write_tools` ⇒ 不可见；仅传消息开关但部署关闭 ⇒ 不可见；四重门任一关闭 ⇒ 不可见/直调失败；前端取消确认仍发请求 ⇒ e2e 变红。
