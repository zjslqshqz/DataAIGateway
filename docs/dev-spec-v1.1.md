# 数据库 MCP 服务与 MCP 网关平台 — 开发任务规格书

> **版本** v1.1 · **供开发 Agent 直接执行**
> 后端 Rust · 前端 Vue 3 · 任务总数 **35**（BE 17 + FE 12 + OPS 6）

---

## 版本变更记录（v1.0 → v1.1）

v1.1 是 v1.0 的**修订版**，不新增产品范围，只修正规格书中的矛盾、缺口与不可执行点。任务编号保持向后兼容：`BE-01~BE-12`、`FE-01~FE-12`、`OPS-01~OPS-05` 语义不变，新增任务从 `BE-13` / `OPS-06` 起。

| # | v1.0 问题 | 严重度 | v1.1 处理 |
|---|---|---|---|
| 1 | `platform-server` 二进制无归属，OPS-01 的 `--bin platform-server` 无法构建 | 阻断 | 新增第 9 个 crate `platform-server`（新增任务 **BE-17**），初始化命令以 `--bin` 创建 |
| 2 | 端口 `3000` / `15000` / `15020` 三处矛盾 | 阻断 | 统一见 [§7 全局技术决策](#7-全局技术决策)：管理 API `3000`、MCP HTTP `3001`（见 F23）、指标 `15020`（仅回环），移除 `15000` |
| 3 | 页头标「27 个任务」，实际 29 个 | 文档 | 更正为 **35 个**（BE 17 + FE 12 + OPS 6） |
| 4 | 指标名 `agentgateway_*` 与全篇 `platform` 命名不一致 | 文档 | 统一为 `platform_*` |
| 5 | OAuth2 认证有描述、无实现任务 | 阻断 | 新增 **BE-13**（API Key + OAuth2 中间件） |
| 6 | API Key 有存储（`ApiKeyRepo`）、无校验中间件 | 高 | 并入 **BE-13** |
| 7 | `CredentialRef` 枚举含 Vault / K8sSecret，但无解析器 | 高 | 新增 **BE-14**（Vault / K8s Secret 解析器） |
| 8 | `/api/v1/settings` 无存储表支撑 | 高 | 新增 **BE-15**（settings 迁移 + `SettingsRepo`） |
| 9 | 外部 MCP 联邦（`ExternalMcpTarget`）无配置来源 | 中 | 新增 **BE-16**（外部目标迁移 + Repo + Admin API） |
| 10 | 无 CI/CD 流水线 | 中 | 新增 **OPS-06**（`.cnb.yml`） |
| 11 | workspace 依赖缺 `tower`、`tower-http`、`tower_governor`、`clap`、`testcontainers`、指标与 OAuth2/Vault/K8s 相关 crate | 高 | 补全依赖清单（[§1.1](#11-后端-workspace-初始化)） |
| 12 | 声明了 `deadpool` 但实现用 `sqlx::PgPoolOptions` | 低 | 移除 `deadpool` |
| 13 | BE-02 同时要求「不要用 Arc 包 Pool」与 `DashMap<String, Arc<Pool>>` | 高 | 统一为 `DashMap<String, Pool>`（sqlx `Pool` 本身是 Clone 的引用计数句柄） |
| 14 | 依赖图漏边 `BE-04 → BE-05`（传输层 handler 依赖工具注册表） | 中 | 修正依赖图（[§5](#5-任务依赖关系)） |
| 15 | 只有 `acquire_timeout`，无查询执行超时 | 高 | BE-02 / BE-04 增加语句级超时约束 |
| 16 | `users.username` 全局唯一，多租户下会撞名 | 中 | 改为 `UNIQUE (tenant_id, username)` |
| 17 | SQL 反例 `SELECT * FROM (DELETE ... RETURNING *)` 多数方言无法解析，用例失真 | 低 | 替换为可解析的嵌套写操作用例 |
| 18 | 前端初始化命令缺 `frontend/` 目录；`@aivue/mcp-client` 来源存疑 | 中 | 补 `mkdir`，附包名核实与回退方案（`@modelcontextprotocol/sdk`） |
| 19 | 无配置文件骨架，`ENTRYPOINT -f /etc/platform/default.yaml` 无对应文件 | 中 | 新增 [§1.4 配置文件骨架](#14-配置文件骨架) |

### v1.1 技术校对（2026-10-14 联网核对 crates.io / npm / docs.rs）

v1.1 定稿前对全部外部依赖与 SDK API 做了联网核对，**发现初稿存在多处事实性错误**，已修正：

| # | 校对点 | 初稿 | 实测 / 修正 |
|---|---|---|---|
| F1 | `rust-mcp-sdk` 版本 | 0.9 | **2.0.0**（2026-08-27 发布，落后 2 个大版本） |
| F2 | 其 feature 名 | `features = ["full"]` | **不存在 `full`** → 改 `default-features = false, features = ["server","macros","stdio","streamable-http"]` |
| F3 | 服务器处理器 trait | `ServerHandler` | 推荐 **`McpServerHandler`**（配 `server_runtime`） |
| F4 | HTTP 服务器底层 | 「基于 Axum 的服务器」 | **Hyper**（`mcp_http` 模块，`McpAppState`）；非 Axum |
| F5 | 工具注册方式 | `HashMap<String, Box<dyn McpTool>>` | SDK **无 `McpTool` trait** → 用 **`tool_box!`** 宏生成工具箱枚举 + `TryFrom<CallToolRequestParams>` |
| F6 | JSON Schema 派生 | 未指明（初稿曾加 `schemars`） | **`rust_mcp_sdk::macros::JsonSchema`**（SDK 自带）→ 移除 `schemars` |
| F7 | `#[mcp_tool]` 参数 | 未说明 | `name` 与 `description` **均为必填参数** |
| F8 | 工具链 MSRV | `1.83` / `rust:1.83-slim` | **1.94**（由 `sqlx` 0.9 决定）/ `rust:1.94-slim` |
| F9 | `sqlx` | 0.8 | 0.9.0 |
| F10 | `sqlparser` | 0.55 | 0.63.0 |
| F11 | `tower-http` | 0.6 | 0.7.1 |
| F12 | `tower_governor` | 0.5 | 0.8.0 |
| F13 | `oauth2` | 4 | 5.0.0 |
| F14 | `kube` | 0.99 | 4.2.0 |
| F15 | `jsonwebtoken` | 9 | 11.1.0 |
| F16 | `argon2` | 0.5 | 0.6.0 |
| F17 | `hashicorp_vault` | 3 | **2.1.1**（v3 不存在） |
| F18 | `metrics-exporter-prometheus` | 0.16 | 0.18.3 |
| F19 | `sha2` | 0.10 | 0.11.1 |
| F20 | `testcontainers` | 0.24 | 0.28.0；另需补 **`testcontainers-modules` 0.15**（`postgres` / `mysql` 特性） |
| F21 | 前端 `vue-router` | `@4` | `@5`（最新 5.4.0） |
| F22 | `@aivue/mcp-client` | 存疑、备了回退 | **确认存在**（1.0.0），可直接用 |
| F23 | MCP HTTP 端口 | 与管理 API 共用 `3000` | 因内置服务器为 Hyper，**默认独立监听 `3001`**（已同步 nginx / compose / §7） |

> 经核对**无需调整**：`axum` 0.8、`notify` 8、`thiserror` 2、`tower` 0.5、`dashmap` 6、`metrics` 0.24、`clap` 4、`arc-swap` 1、`secrecy` 0.10、`serde*`。
>
> 版本正确性以 **2026-10-14** 的 crates.io / npm 实测为准。

---

## 0. 平台功能描述

### 0.1 平台是什么

面向 AI Agent 的数据库接入与管理平台。核心目标：把「为每个数据库手动部署 MCP 服务器」变成「在平台上注册数据源即可自动暴露为 MCP 工具」。平台同时提供统一 MCP 网关、认证授权、限流审计和可视化管理界面，让 AI Agent 能够**安全、可控、可观测**地访问企业数据库。

### 0.2 核心价值

- **注册即用**：注册数据源后自动生成数据库 MCP 服务，无需单独部署
- **统一入口**：所有 Agent 通过一个 MCP 网关端点访问所有数据库
- **凭证隔离**：Agent 不持有数据库凭证，凭证由平台统一管理
- **安全可控**：SQL 只读白名单、多租户隔离、限流、审计日志
- **可视化运营**：Web 界面完成数据源管理、工具调用、日志查询

### 0.3 四大功能模块

| 模块 | 说明 |
|---|---|
| **1. 统一数据源管理** | 集中注册 PostgreSQL / MySQL / SQLite。每个数据源含连接信息、凭证引用、连接池配置、只读开关、允许 Schema 列表。凭证支持环境变量 / HashiCorp Vault / Kubernetes Secret 三种引用方式，禁止明文存储。连接池在平台启动时创建，支持健康检查与优雅关闭。 |
| **2. 数据库 MCP 服务** | 将数据源自动暴露为 MCP 工具集。工具：`list_schemas`、`list_tables`、`describe_table`、`execute_query`、`sample_data`、`search_schema`。全部经 SQL AST 白名单校验，仅放行只读语句；结果默认最多 1000 行 / 5MB。 |
| **3. MCP 网关** | 统一入口，支持 stdio 与 Streamable HTTP 双传输。能力：认证鉴权（**JWT / OAuth2 / API Key**）、多租户隔离、路由分发与联邦、全局与按数据源限流、审计日志、配置热重载。 |
| **4. 可视化管理平台** | Vue 3 + Ant Design Vue。仪表盘、数据源管理、MCP 工具页、审计日志、系统设置、RBAC。 |

### 0.4 数据库 MCP 工具清单

| 工具名 | 功能 | 只读 |
|---|---|---|
| `list_schemas` | 列出所有 schema | ✓ |
| `list_tables` | 列出指定 schema 下的表 | ✓ |
| `describe_table` | 获取表详细结构（列、类型、约束、索引） | ✓ |
| `execute_query` | 执行 SELECT 查询，结果自动截断 | ✓ |
| `sample_data` | 采样指定表的 N 行数据 | ✓ |
| `search_schema` | 按关键词搜索表名和列名 | ✓ |

### 0.5 典型使用角色

| 角色 | 使用方式 | 典型场景 |
|---|---|---|
| 平台管理员 | Web 界面注册数据源、配置限流、查看审计日志 | 接入新业务库、排查异常调用 |
| 运维人员 | Web 界面监控数据源健康度、查看调用统计 | 日常巡检、容量规划 |
| AI Agent | MCP 协议（stdio / HTTP）连接网关，调用数据库工具 | Claude / Cursor / 自研 Agent 查询数据库 |
| 开发者 | CLI 注册数据源，或在线调用面板调试工具 | 本地开发调试、CI 集成 |

### 0.6 典型使用流程

```
1. 管理员登录 Web 界面
2. 在「数据源管理」页注册一个 PostgreSQL 数据源
   └── 填写连接信息 + 凭证引用（如环境变量 PROD_PG_PASSWORD）
   └── 点击「测试连接」验证
3. 平台自动创建连接池，并将该数据源暴露为 MCP 工具
4. 管理员为 Agent 签发 JWT / API Key，指定可访问的数据源
5. AI Agent 通过 MCP 网关连接
   └── tools/list 获取可用工具（带数据源前缀）
   └── prod-pg-analytics_list_tables 查询表列表
   └── prod-pg-analytics_execute_query 执行只读 SQL
6. 网关完成认证、路由、SQL 校验、结果截断、审计记录
7. 管理员在「审计日志」页查看调用记录
```

### 0.7 平台不做什么（边界）

- **不做写入**：仅只读数据访问，不暴露 INSERT / UPDATE / DELETE / DDL
- **不做数据同步**：不复制、不缓存业务数据，只做实时查询代理
- **不做 LLM 推理**：不调用 LLM，仅作为 Agent 与数据库之间的 MCP 桥梁
- **不做 BI 分析**：不提供复杂报表，仅提供基础 Schema 浏览与采样

---

## 1. 项目初始化

### 1.1 后端 Workspace 初始化

> **v1.1 变更**：新增 `platform-server`（二进制 crate）；移除未使用的 `deadpool`；补全依赖。

```bash
mkdir -p backend/crates && cd backend

# 写 workspace Cargo.toml（纯 [workspace]，无 [package]，避免残留孤儿 lib.rs）
cat > Cargo.toml <<'EOF'
[workspace]
resolver = "2"
members = [
    "crates/platform-core",
    "crates/platform-gateway",
    "crates/platform-mcp-server",
    "crates/platform-datasource",
    "crates/platform-auth",
    "crates/platform-admin",
    "crates/platform-storage",
    "crates/platform-cli",
    "crates/platform-server",   # 二进制入口（v1.1 新增）
]

[workspace.package]
edition = "2021"
rust-version = "1.94"          # MSRV 由 sqlx 0.9 决定（见 §7）

[workspace.dependencies]
tokio = { version = "1", features = ["full"] }
axum = "0.8"
tower = "0.5"
tower-http = { version = "0.7", features = ["trace", "cors", "limit"] }
tower_governor = "0.8"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_yaml = "0.9"
sqlx = { version = "0.9", features = ["runtime-tokio", "postgres", "mysql", "sqlite", "tls-rustls", "chrono", "uuid", "json"] }
# rust-mcp-sdk 2.0 没有 "full" feature，必须显式列出所需特性
rust-mcp-sdk = { version = "2.0", default-features = false, features = ["server", "macros", "stdio", "streamable-http"] }
sqlparser = "0.63"
arc-swap = "1"
notify = "8"
thiserror = "2"
anyhow = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
jsonwebtoken = "11"
oauth2 = "5"
argon2 = "0.6"
sha2 = "0.11"
secrecy = "0.10"
uuid = { version = "1", features = ["v4", "serde"] }
chrono = { version = "0.4", features = ["serde"] }
dashmap = "6"
async-trait = "0.1"
clap = { version = "4", features = ["derive"] }
hashicorp_vault = "2"
kube = { version = "4", features = ["client", "runtime"] }
metrics = "0.24"
metrics-exporter-prometheus = "0.18"

[workspace.dev-dependencies]
testcontainers = "0.28"
testcontainers-modules = { version = "0.15", features = ["postgres", "mysql"] }
EOF

# 8 个库 crate
for c in platform-core platform-gateway platform-mcp-server platform-datasource \
         platform-auth platform-admin platform-storage platform-cli; do
    cargo new crates/$c --lib
done

# 1 个二进制 crate
cargo new crates/platform-server --bin
```

> **注意**：上表版本已于 **2026-10-14** 经 crates.io 联网核对。`rust-mcp-sdk` 2.0 **没有 `full` feature**，必须显式列出所需特性；工具链 MSRV 由 `sqlx` 0.9 决定，为 **1.94**（见 [§7 全局技术决策](#7-全局技术决策)）。

### 1.2 前端项目初始化

> **v1.1 变更**：补 `mkdir frontend`；标注 `@aivue/mcp-client` 需核实。

```bash
mkdir -p frontend && cd frontend
pnpm create vite . --template vue-ts
pnpm add ant-design-vue@4 pinia vue-router@5 axios echarts vue-echarts vue-i18n
pnpm add -D unocss @unocss/preset-uno eslint prettier stylelint
```

**MCP 客户端包**：FE-11 需要浏览器端 MCP 客户端库。已核实 `@aivue/mcp-client` **确实存在**（最新 1.0.0），可直接使用；官方 `@modelcontextprotocol/sdk`（1.32.1）作为备选。

```bash
pnpm add @aivue/mcp-client          # 1.0.0
# 备选：pnpm add @modelcontextprotocol/sdk
```

> `useMCP` composable（FE-11）须对底层库做一层薄封装，便于替换。

### 1.3 开发数据库初始化

```bash
docker run -d --name pg-platform \
  -e POSTGRES_PASSWORD=postgres \
  -e POSTGRES_DB=platform \
  -p 5432:5432 postgres:16

cargo install sqlx-cli --no-default-features --features postgres
```

### 1.4 配置文件骨架

> **v1.1 新增**：v1.0 的 `ENTRYPOINT -f /etc/platform/default.yaml` 无对应文件定义。

`config/default.yaml`（字段与 BE-01 的 `AppConfig` 一一对应）：

```yaml
server:
  addr: "0.0.0.0:3000"        # 管理 API（/api/v1/*）
  request_timeout_secs: 30

stats:
  addr: "127.0.0.1:15020"     # Prometheus 指标，仅回环

database:
  url: "postgres://postgres:postgres@localhost:5432/platform"
  max_connections: 10
  acquire_timeout_secs: 5

auth:
  jwt_secret: "${PLATFORM_JWT_SECRET}"   # 仅允许环境变量注入，禁止明文
  jwt_ttl_secs: 3600
  oauth2:
    enabled: false
    issuer: ""
    audience: ""

mcp:
  http_addr: "0.0.0.0:3001"    # MCP Streamable HTTP 独立监听
  max_result_rows: 1000
  max_result_bytes: 5242880    # 5MB
  query_timeout_secs: 15       # v1.1 新增：语句级超时

rate_limit:
  global_qps: 100
  per_datasource_qps: 20

audit:
  enabled: true

logging:
  level: "info"
  format: "json"
```

`config/default.yaml` 中**不得出现明文密码**；所有敏感值通过 `${ENV_VAR}` 占位，由 BE-01 的 `AppConfig::from_file` 在加载时展开。

---

## 2. 后端开发任务

### BE-01 platform-core — 核心类型与配置模型

**目标**：定义所有 crate 共享的类型、错误枚举和配置结构。

**文件路径**：`crates/platform-core/src/`

**具体实现**

1. **lib.rs** — 模块声明与公共导出
2. **error.rs** — `PlatformError` 枚举（`thiserror`）：
   `DataSourceNotFound(String)`、`CredentialNotFound(String)`、`SqlRejected(String)`、`SqlParseError(String)`、`ToolNotFound(String)`、`Unauthorized`、`Forbidden`、`DatabaseError(#[from] sqlx::Error)`
3. **config.rs** — `AppConfig` 结构，含 `server` / `stats` / `database` / `auth` / `mcp` / `rate_limit` / `audit` / `logging` 字段；实现 `from_file(path)`（含 `${ENV}` 占位展开）与 `validate()`
4. **types.rs** — `DatabaseType`、`DataSourceStatus`、`Role`、`HealthStatus`、`QueryResult`、`TableInfo`、`TableSchema` 等

**依赖**：serde, serde_yaml, thiserror, sqlx, chrono, uuid

**验收标准**

- `cargo build -p platform-core` 无警告通过
- 单元测试覆盖 `AppConfig::from_file` 的加载、`${ENV}` 展开与校验
- `PlatformError` 的 `Display` 输出包含足够上下文

---

### BE-02 platform-datasource — 数据源注册与连接池管理

**目标**：实现数据源注册、连接池创建、健康检查与凭证解析。

**文件路径**：`crates/platform-datasource/src/`

**具体实现**

1. **credential.rs** — `CredentialRef` 枚举（Env / Vault / K8sSecret / Inline）与 `CredentialResolver` trait；实现 `EnvResolver` 与 `CompositeResolver`（按引用类型分发）
   - `Inline` 仅用于本地测试，`validate()` 时若生产配置出现 Inline 必须报错
2. **pool.rs** — `DataSourceRegistry`，使用 `DashMap<String, Pool>` 存储活跃连接池
3. **adapter.rs** — `DatabaseAdapter` trait：`list_schemas`、`list_tables`、`describe_table`、`execute_readonly`、`sample_data`、`search_schema`；实现 `PostgresAdapter` / `MySqlAdapter` / `SqliteAdapter`
4. **registry.rs** — `register`、`remove`、`health_check`

**关键约束**

> **连接池**：启动时创建一次，不在请求处理中创建。必须设置 `acquire_timeout`，避免池饱和时请求永久挂起。
>
> **`Pool` 自身即引用计数 + `Clone` 的句柄**，因此存储类型就是 `DashMap<String, Pool>`——**不要**再用 `Arc` 或 `Mutex` 包裹。
>
> **语句超时**（v1.1 新增）：`acquire_timeout` 只管拿连接，管不住慢 SQL。适配器在每次执行前设置语句级超时（PG: `SET LOCAL statement_timeout`；MySQL: `max_execution_time`；SQLite: 应用层 `tokio::time::timeout`），默认取 `mcp.query_timeout_secs`。

```rust
// 正确做法
let pool = PgPoolOptions::new()
    .max_connections(10)
    .acquire_timeout(Duration::from_secs(5))
    .connect_with(opts).await?;

// 存储：Pool 本身可 Clone，无需 Arc
registry: DashMap<String, Pool>,
```

**依赖**：sqlx, dashmap, async-trait, tokio, platform-core

**验收标准**

- 使用 `testcontainers` 启动真实 PostgreSQL / MySQL 容器，验证建池与 `list_tables` 结果
- SQLite 适配器用 `:memory:` 测试
- 数据源不可达时 `health_check` 返回 `healthy: false`，不 panic
- 慢 SQL 在超时后返回错误而非无限占用连接

---

### BE-03 platform-mcp-server — SQL 安全校验模块

**目标**：基于 AST 的 SQL 只读白名单校验。

**文件路径**：`crates/platform-mcp-server/src/sql_guard.rs`

**具体实现**

1. `validate_readonly(sql: &str, dialect: DatabaseType) -> Result<String, PlatformError>`
2. 解析流程：
   - `sqlparser::parser::Parser::parse_sql` 解析为 AST 列表
   - `statements.len() == 1`，多语句直接拒绝
   - 仅放行 `Query`、`Explain`、`Show`，其余拒绝
3. 递归遍历 `Query` 的 `SetExpr`，检查嵌套查询与 CTE 内不含写操作
4. 检查危险函数（如 `LOAD_FILE`）与 `INTO OUTFILE` 子句

**验收标准**

| 输入 SQL | 预期结果 |
|---|---|
| `SELECT * FROM users` | ✓ 通过 |
| `SELECT * FROM users; DROP TABLE users` | ✗ 拒绝（多语句） |
| `INSERT INTO users VALUES (1)` | ✗ 拒绝（非只读） |
| `WITH d AS (DELETE FROM users RETURNING id) SELECT * FROM d` | ✗ 拒绝（CTE 内写操作） |
| `SELECT * FROM (UPDATE users SET x=1 RETURNING *) AS t` | ✗ 拒绝（子查询内写操作） |
| `SELECT LOAD_FILE('/etc/passwd')` | ✗ 拒绝（危险函数） |

> v1.1 变更：原 `SELECT * FROM (DELETE ... RETURNING *)` 多数方言无法解析、会被语法层先拒，改用可解析的 CTE / 子查询写操作用例，确保测的是白名单逻辑本身。

---

### BE-04 platform-mcp-server — MCP 工具定义与执行

**目标**：用 `rust-mcp-sdk` 的 `#[mcp_tool]` 宏定义六个数据库工具。

**文件路径**：`crates/platform-mcp-server/src/tools/`

**具体实现**

1. **schemas.rs** — `ListSchemasTool`（无参 → `Vec<String>`）
2. **tables.rs** — `ListTablesTool`（`schema: Option<String>` → `Vec<TableInfo>`）
3. **describe.rs** — `DescribeTableTool`（`schema: String, table: String` → `TableSchema`）
4. **query.rs** — `ExecuteQueryTool`（`sql: String, limit: Option<usize>` → `QueryResult`），执行前调用 BE-03 的 `validate_readonly`
5. **sample.rs** — `SampleDataTool`（`schema, table, limit`）
6. **search.rs** — `SearchSchemaTool`（`keyword: String` → `Vec<SearchResult>`）
7. **registry.rs** — 用 SDK 的 `tool_box!` 宏注册全部工具（见下），对外暴露 `list()` / `call(name, args, ctx)`
8. **result.rs** — 结果截断：最多 1000 行 / 5MB，超出时截断并置 `truncated: true`

**工具定义方式（rust-mcp-sdk 2.0，已联网核对）**

```rust
// 每个工具：#[mcp_tool(name, description)] 两个参数均为必填 + derive JsonSchema（SDK 自带派生，非 schemars）
#[mcp_tool(name = "list_tables", description = "列出指定 schema 下的表")]
#[derive(JsonSchema)]
struct ListTablesTool {
    #[json_schema(description = "目标 schema，缺省为默认 schema")]
    schema: Option<String>,
}

// tool_box! 汇总为工具箱枚举，自动生成 tools() 与 TryFrom<CallToolRequestParams>
tool_box!(DatabaseTools, [ListSchemasTool, ListTablesTool, DescribeTableTool,
                          ExecuteQueryTool, SampleDataTool, SearchSchemaTool]);
```

- `JsonSchema` 派生来自 `rust_mcp_sdk::macros::JsonSchema`（**不是** `schemars`，故不引入该依赖）
- 字段级用 `#[json_schema(...)]` 约束参数
- 派发统一走 `DatabaseTools` 的 `TryFrom<CallToolRequestParams>`，**不要**自定义 `McpTool` trait（SDK 2.0 无此 trait）

**依赖**：rust-mcp-sdk, platform-core, platform-datasource, tokio

**验收标准**

- MCP Inspector 验证 `tools/list` 返回六个工具及正确 JSON Schema
- `tools/call` 调用 `list_tables` 返回真实表列表
- `execute_query` 对写操作返回错误响应
- 超过 1000 行的查询结果被截断且 `truncated: true`

---

### BE-05 platform-gateway — MCP 网关传输层

**目标**：实现 stdio 与 Streamable HTTP 双传输。

**文件路径**：`crates/platform-gateway/src/`

**具体实现**

1. **transport/mod.rs** — `TransportType` 枚举（`Stdio` / `Http { addr }`）
2. **transport/stdio.rs** — 用 `rust-mcp-sdk` stdio 运行时启动
3. **transport/http.rs** — 用 `rust-mcp-sdk` 2.0 的**内置 HTTP 服务器**（`mcp_http` 模块，**Hyper 实现**）提供 Streamable HTTP 端点；该模块自带 `DnsRebindingOptions`（DNS 重绑定保护）与 `McpMountOptions`（供各 Web 框架挂载）
4. **handler.rs** — 实现 **`McpServerHandler`** trait（`server_runtime` 推荐，内置 initialize / ping 默认实现）：`tools/list`、`tools/call`、`resources/list`、`resources/read`；工具查询委派给 BE-04 的 `DatabaseTools`

> **架构说明**：SDK 内置服务器基于 Hyper，与管理 API 的 Axum 服务**不是同一 Router**，默认**独立监听 `0.0.0.0:3001`**（见 [§7](#7-全局技术决策)）。若确认 `mcp_http::mount` 提供可用的 Axum 集成，可合并回 3000。

**依赖**：rust-mcp-sdk, axum, platform-mcp-server (**BE-04**), platform-core

**验收标准**

- stdio 模式可被 MCP Inspector 连接
- HTTP 模式可用 `curl` 发送 JSON-RPC 并收到正确响应
- 多客户端并发互不干扰

---

### BE-06 platform-gateway — 认证、限流与审计中间件

**目标**：JWT 认证、租户上下文注入、限流、审计。**API Key / OAuth2 见 BE-13。**

**文件路径**：`crates/platform-gateway/src/middleware/`

**具体实现**

1. **auth.rs** — `auth_middleware`：从 `Authorization: Bearer <token>` 提取 JWT，验签与过期检查，解析 `Claims`（`sub`、`tenant_id`、`role`、`datasource_ids`），注入 `TenantContext`
2. **rate_limit.rs** — 全局限流用 `tower_governor`；按数据源限流用 `DashMap<String, RateLimiter>`，每数据源独立令牌桶
3. **audit.rs** — `audit_middleware`：记录工具名、租户 ID、数据源 ID、耗时、结果行数、状态

**依赖**：axum, tower, tower_governor, jsonwebtoken, dashmap, platform-auth, platform-core

**验收标准**

- 无 Token → 401；无效 Token → 401；越限 → 429
- 审计日志含完整调用上下文

---

### BE-07 platform-gateway — 路由与后端联邦

**目标**：工具名解析、数据源路由、外部 MCP 转发（外部目标配置见 BE-16）。

**文件路径**：`crates/platform-gateway/src/router.rs`

**具体实现**

1. `McpRouter` 持有 `DataSourceRegistry` 与外部目标视图
2. `dispatch(tool_name, ctx)`：
   - 命中外部 MCP 目标（带前缀）→ 转发
   - 解析工具名到数据源：`<datasource_id>_<tool_name>`；单数据源时可用裸工具名
   - 校验租户是否有权访问该数据源
   - 取适配器，调用工具逻辑
3. 多目标工具名冲突用 target 前缀解决：`prod-postgres_list_tables`

**依赖**：platform-datasource, platform-mcp-server, platform-core

**验收标准**

- 配置两个数据源后 `tools/list` 含带前缀工具名
- `prod-postgres_list_tables` 正确路由
- 未授权数据源调用被拒

---

### BE-08 platform-auth — JWT 签发与 RBAC

**目标**：认证服务与权限模型（JWT 部分）。

**文件路径**：`crates/platform-auth/src/`

**具体实现**

1. **jwt.rs** — `Claims`（`sub`、`tenant_id`、`role`、`datasource_ids`、`exp`、`iat`）；`AuthService::issue_token` / `verify_jwt`
2. **rbac.rs** — `Role` 枚举与权限矩阵
3. **password.rs** — `argon2` 密码哈希与验证（Argon2id）

**权限矩阵**

| 角色 | 数据源读 | 数据源写 | 工具调用 | 审计查询 | 系统设置 |
|---|---|---|---|---|---|
| admin | ✓ | ✓ | ✓ | ✓ | ✓ |
| operator | ✓ | ✓ | ✓ | ✓ | ✗ |
| viewer | ✓ | ✗ | ✓ | ✗ | ✗ |

**验收标准**：签发 Token 可验证并返回正确 Claims；过期 Token 失败；Argon2id 哈希验证正确。

---

### BE-09 platform-storage — 平台元数据存储

**目标**：平台自身数据库的 CRUD。

**文件路径**：`crates/platform-storage/src/` + `migrations/`

**迁移文件 `migrations/001_initial.sql`**

```sql
CREATE TABLE tenants (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE users (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenants(id),
    username TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'operator', 'viewer')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, username)   -- v1.1：改为租户内唯一
);

CREATE TABLE datasources (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenants(id),
    name TEXT NOT NULL,
    db_type TEXT NOT NULL CHECK (db_type IN ('postgres', 'mysql', 'sqlite')),
    host TEXT, port INTEGER, database TEXT, username TEXT,
    credential_ref JSONB NOT NULL,
    pool_config JSONB NOT NULL,
    readonly BOOLEAN NOT NULL DEFAULT TRUE,
    allowed_schemas JSONB NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'enabled',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE audit_logs (
    id BIGSERIAL PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    user_id TEXT,
    tool_name TEXT NOT NULL,
    datasource_id TEXT,
    params JSONB,
    result_rows INTEGER,
    duration_ms BIGINT,
    status TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_audit_tenant_time ON audit_logs(tenant_id, created_at DESC);
```

**具体实现**

1. **tenant.rs** — `TenantRepo`：`create` / `get` / `list`
2. **user.rs** — `UserRepo`：`create` / `get_by_username` / `list_by_tenant`
3. **datasource.rs** — `DataSourceRepo`：`save` / `get` / `list_by_tenant` / `update` / `delete`
4. **audit.rs** — `AuditRepo`：`record` / `query`（时间范围、工具名、状态筛选，分页）
5. **api_key.rs** — `ApiKeyRepo`：`create` / `verify` / `revoke`

**验收标准**：`sqlx migrate run` 建表成功；各 Repo 有单元测试；审计查询支持分页与筛选；同租户内用户名唯一、跨租户可重名。

---

### BE-10 platform-admin — 管理 REST API

**目标**：为前端提供完整 RESTful 管理接口。

**文件路径**：`crates/platform-admin/src/`

**路由定义**

```
POST   /api/v1/auth/login                  → 登录，返回 JWT
GET    /api/v1/datasources                 → 列表（type/status/keyword 筛选）
POST   /api/v1/datasources                 → 创建
GET    /api/v1/datasources/:id             → 详情
PUT    /api/v1/datasources/:id             → 更新
DELETE /api/v1/datasources/:id             → 删除
POST   /api/v1/datasources/:id/test        → 测试连接
PATCH  /api/v1/datasources/:id             → 启用/禁用
GET    /api/v1/mcp/tools                   → MCP 工具列表
POST   /api/v1/mcp/tools/:name/call        → 调用工具
GET    /api/v1/mcp/external                → 外部 MCP 目标列表（v1.1，见 BE-16）
POST   /api/v1/mcp/external                → 注册外部 MCP 目标（v1.1）
DELETE /api/v1/mcp/external/:id            → 删除外部 MCP 目标（v1.1）
GET    /api/v1/audit/logs                  → 审计日志（分页）
GET    /api/v1/audit/logs/export           → 导出 CSV
GET    /api/v1/settings                    → 系统设置（v1.1，见 BE-15）
PUT    /api/v1/settings                    → 更新设置（v1.1）
GET    /api/v1/health                      → 健康检查
```

**统一响应格式**

```json
{ "code": 0, "data": {}, "message": "ok" }
```

错误响应 `code != 0`，`message` 为错误描述。

**依赖**：axum, platform-storage, platform-datasource, platform-mcp-server, platform-gateway, platform-auth

**验收标准**：所有端点有集成测试；数据源 CRUD 端到端可用；连接测试返回真实延迟。

---

### BE-11 platform-core — 配置热重载

**目标**：基于 `arc-swap` + `notify` 的配置热更新。

**文件路径**：`crates/platform-core/src/hot_reload.rs`

**具体实现**

1. `HotReloadConfig` 持有 `ArcSwap<AppConfig>`
2. `spawn_watcher(path)` 用 `notify` 监听文件变更
3. 变更时异步加载新配置；校验通过则 `store(Arc::new(new_config))`，失败则记录错误并保留旧配置
4. 读取方一律通过 `current()` 取 `Arc<AppConfig>`

**依赖**：arc-swap, notify, tokio

**验收标准**：改配置后新请求用新配置、在途请求不受影响；写入无效配置时旧配置继续生效并输出错误日志。

---

### BE-12 platform-cli — 命令行工具

**目标**：数据源注册与配置管理 CLI。

**命令**

```bash
# 注册数据源
platform-cli datasource add \
  --id prod-pg-analytics --type postgres \
  --host pg.internal --port 5432 --database analytics \
  --username mcp_readonly \
  --credential-ref '{"type":"env","var":"PROD_PG_PASSWORD"}'

platform-cli datasource list
platform-cli datasource test --id prod-pg-analytics
platform-cli config validate --file config.yaml
```

**依赖**：clap, platform-datasource, platform-storage

**验收标准**：`--help` 完整；注册后 `list` 可见；无效配置 `validate` 返回非零退出码。

---

### BE-13 platform-gateway — API Key 与 OAuth2 认证中间件 ⭐新增

**目标**：补齐 v1.0 缺失的两类认证方式，与 JWT 组成统一认证链。

**背景**：v1.0 功能描述声称支持「JWT / OAuth2 / API Key」，但只有 JWT 有实现；`ApiKeyRepo`（BE-09）只有存储、无校验。

**文件路径**：`crates/platform-gateway/src/middleware/`

**具体实现**

1. **api_key.rs** — `api_key_middleware`：读 `X-API-Key` 头 → SHA-256 哈希后查 `ApiKeyRepo` → 命中且未吊销则构造 `TenantContext` 注入；未命中 → 401
2. **oauth2.rs** — `oauth2_middleware`：从 `Authorization: Bearer` 取 OIDC access token，按 `issuer` 拉取 JWKS（带缓存）验签，映射 claims 到 `TenantContext`
3. **composite_auth.rs** — 认证链：按配置的启用顺序尝试 `JWT → API Key → OAuth2`，任一成功即放行；全部失败 → 401。**改造 BE-06 的 `auth_middleware` 为该链的一环**

**依赖**：axum, tower, platform-auth, platform-storage, oauth2, sha2, jsonwebtoken

**验收标准**

- 有效 API Key → 200；无效 → 401；已吊销 → 401
- OAuth2 token 经 JWKS 验签成功；签名错误 → 401；`iss`/`aud` 不符 → 401
- 三种方式并发启用时互不干扰

---

### BE-14 platform-datasource — Vault 与 K8s Secret 凭证解析器 ⭐新增

**目标**：实现 `CredentialRef` 中已声明但未实现的 `Vault` / `K8sSecret` 两种解析器。

**背景**：v1.0 的 `CredentialRef` 枚举列了 4 种，但 BE-02 只实现 `EnvResolver`。

**文件路径**：`crates/platform-datasource/src/credential/`

**具体实现**

1. **vault.rs** — `VaultResolver`：按 `{type:"vault", path, key}` 读取 KV v2 secret；支持 token / AppRole 认证
2. **k8s.rs** — `K8sSecretResolver`：按 `{type:"k8s", namespace, name, key}` 读取 Secret；使用 in-cluster ServiceAccount
3. **composite.rs** — 扩展 `CompositeResolver`，分发全部 4 种引用类型
4. 解析结果以 `secrecy::SecretString` 承载，实现 `Debug` 脱敏，禁止写入日志

**依赖**：hashicorp_vault, kube, secrecy, platform-core

**验收标准**

- 用 mock Vault / K8s API Server 验证读取路径与解析结果
- 凭证缺失返回 `CredentialNotFound`；连接错误可区分
- 日志中不出现明文凭证（回归测试断言）

---

### BE-15 platform-storage — 系统设置存储 ⭐新增

**目标**：为 `/api/v1/settings` 与限流在线配置提供持久化。

**背景**：v1.0 有 `GET/PUT /api/v1/settings` 与前端限流配置页，但迁移文件中无 settings 表。

**文件路径**：`crates/platform-storage/src/settings.rs` + `migrations/003_settings.sql`

**迁移文件 `migrations/003_settings.sql`**

```sql
CREATE TABLE settings (
    tenant_id  TEXT NOT NULL,
    key        TEXT NOT NULL,
    value      JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, key)
);
```

**具体实现**

1. `SettingsRepo`：`get(tenant_id, key)` / `set(tenant_id, key, value)` / `get_all(tenant_id)`
2. 定义受管 key 白名单：`rate_limit.global_qps`、`rate_limit.per_datasource_qps`、`audit.enabled`、`ui.theme` 等
3. 写入后通知 `HotReloadConfig` / 限流中间件，使配置热生效

**依赖**：sqlx, serde_json, platform-core

**验收标准**

- settings CRUD 单元测试通过
- 修改 `rate_limit.global_qps` 后无需重启即生效
- 未知 key 被拒绝

---

### BE-16 platform-gateway — 外部 MCP 联邦配置 ⭐新增

**目标**：为 `McpRouter` 的外部 MCP 目标提供配置来源与管理接口。

**背景**：v1.0 的 `McpRouter` 持有 `HashMap<String, ExternalMcpTarget>`，但无表、无 API、无配置说明。

**文件路径**：`crates/platform-gateway/src/federation.rs` + `crates/platform-storage/src/external_target.rs` + `migrations/004_external_mcp.sql`

**迁移文件 `migrations/004_external_mcp.sql`**

```sql
CREATE TABLE external_mcp_targets (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenants(id),
    name       TEXT NOT NULL,                 -- 作为工具名前缀
    url        TEXT NOT NULL,
    transport  TEXT NOT NULL CHECK (transport IN ('http', 'stdio')),
    auth_ref   JSONB,                         -- 复用 CredentialRef
    enabled    BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
```

**具体实现**

1. `ExternalTargetRepo`：`list_by_tenant` / `save` / `delete`
2. `McpRouter` 启动时从存储加载启用中的目标，变更时热刷新
3. Admin API：`GET/POST/DELETE /api/v1/mcp/external`（已并入 BE-10 路由表）
4. 转发时对远端工具名统一加 `{name}_` 前缀；远端不可达时该目标工具从 `tools/list` 中剔除并记录告警

**依赖**：rust-mcp-sdk, platform-storage, platform-core

**验收标准**

- 注册一个 mock 外部 MCP 服务后，`tools/list` 合并其工具并带前缀
- 调用带前缀工具正确转发并返回结果
- 远端宕机时平台不崩溃，相关工具下线

---

### BE-17 platform-server — 二进制组装与启动 ⭐新增

**目标**：补上 v1.0 缺失的可执行入口。这是把前述所有 crate 组装成可运行服务的任务。

**背景**：v1.0 的 OPS-01 构建 `--bin platform-server` 并以其为 ENTRYPOINT，但初始化命令中不存在该二进制，按文档无法产出可运行的程序。

**文件路径**：`crates/platform-server/src/main.rs`

**具体实现**

1. **CLI** — 用 `clap` 提供 `-f/--config <path>`（默认 `/etc/platform/default.yaml`）
2. **日志** — 初始化 `tracing-subscriber`（json + env-filter，`RUST_LOG` 覆盖）
3. **配置** — `AppConfig::from_file` → `validate()` → 包进 `HotReloadConfig`（BE-11）并启动 watcher
4. **数据层** — 建平台库连接池、跑 `sqlx migrate`、构造各 `Repo`（BE-09）
5. **连接池注册** — 遍历启用中的数据源，**启动时**创建各自连接池并注册进 `DataSourceRegistry`（BE-02）
6. **装配** — 构造 `ToolRegistry`（BE-04）、`McpRouter`（BE-07 / BE-16）、认证链（BE-06 / BE-13）
7. **路由** — 组装 axum `Router`：`/api/v1/*`（BE-10）+ `/api/v1/health`；用 `with_state(...)` 注入共享状态；挂 CORS / trace / 限流中间件
8. **监听** — 三个 listener 并发：
   - `0.0.0.0:3000` — 管理 API（Axum）
   - `0.0.0.0:3001` — MCP Streamable HTTP（`rust-mcp-sdk` 内置 Hyper 服务器，BE-05）
   - `127.0.0.1:15020` — Prometheus 指标
9. **优雅关闭** — 监听 `SIGTERM` / `SIGINT`，停止接收新请求、等待在途请求、关闭连接池与 watcher

**依赖**：全部 backend crate, clap, tokio, axum, tower-http, metrics-exporter-prometheus, tracing-subscriber

**验收标准**

- `cargo run -p platform-server -f config/default.yaml` 成功启动
- `GET /api/v1/health` 返回 `{ "code": 0, "data": { "status": "ok" } }`
- `curl -X POST localhost:3001/mcp` 可完成 MCP 初始化握手
- `curl -s localhost:15020/metrics` 可抓取 `platform_*` 指标
- `Ctrl-C` 后进程干净退出、无 panic

---

## 3. 前端开发任务

### FE-01 项目基础设施

**目标**：Vue 3 + Ant Design Vue 骨架。

**文件路径**：`frontend/`

**具体实现**

1. **vite.config.ts** — `@` 别名指向 `src/`；`/api` 与 `/mcp` 代理到后端 `http://localhost:3000`
2. **main.ts** — 注册 Pinia、Vue Router、i18n、Ant Design Vue
3. **App.vue** — `a-config-provider` 包裹 `router-view`，按 `appStore` 的 `themeMode` / `locale` 动态设置
4. **types/api.ts** — `ApiResponse<T>`、`PageResult<T>`
5. **utils/auth.ts** — `getToken` / `setToken` / `removeToken`（localStorage 封装）

**验收标准**：`pnpm dev` 无错；主题（亮/暗）切换生效；中英文切换生效。

---

### FE-02 Axios 请求封装与 API 层

**文件路径**：`src/api/`

**具体实现**

1. **request.ts** — Axios 实例，baseURL 从 `import.meta.env.VITE_API_BASE_URL` 读取
   - 请求拦截器注入 `Authorization: Bearer <token>`
   - 响应拦截器：`code === 0` 返回 `data`，否则 `message.error` 并 reject
   - 401：清 Token 跳登录；403：提示无权限
2. **auth.ts** — `login` / `getUserInfo`
3. **datasource.ts** — `list` / `create` / `update` / `remove` / `testConnection` / `setStatus`
4. **mcp.ts** — `listTools` / `callTool` / `listExternal` / `createExternal` / `removeExternal`
5. **audit.ts** — `query` / `exportLogs`
6. **settings.ts** — `get` / `update`（v1.1）

**验收标准**：登录后自动注入 Token；过期自动跳登录；全部 API 有 TS 类型。

---

### FE-03 Pinia Store

**文件路径**：`src/stores/`

**具体实现**

1. **user.ts** — `token` / `userInfo` / `roles` / `permissions` / `doLogin` / `fetchUserInfo` / `logout` / `hasPermission(code)`
2. **datasource.ts** — `list` / `loading` / `current` / `fetchList` / `create` / `update` / `remove` / `toggleStatus`
3. **mcp.ts** — `tools` / `loading` / `callHistory` / `fetchTools` / `callTool`
4. **app.ts** — `themeMode` / `locale` / `sidebarCollapsed` / `primaryColor` / `toggleTheme` / `toggleSidebar`，状态持久化到 localStorage
5. **audit.ts** — `list` / `total` / `loading` / `fetchList`

**验收标准**：使用 setup syntax；状态持久化正确；`hasPermission` 逻辑正确。

---

### FE-04 路由与权限守卫

**文件路径**：`src/router/`

**具体实现**

1. **routes.ts** — 路由 `meta` 含 `title` / `icon` / `requiresAuth` / `roles?` / `hidden`
2. **guard.ts** — `beforeEach`：白名单（`/login`）放行；无 Token 跳登录；有 Token 无 userInfo 时 `fetchUserInfo`；`meta.roles` 不满足跳 `/403`
3. **SideMenu.vue** — 按路由配置与角色动态渲染菜单，过滤无权项

**验收标准**：不同角色菜单不同；直接访问无权路由跳 403；刷新保持登录态。

---

### FE-05 布局组件

**文件路径**：`src/layout/`

**具体实现**

1. **BasicLayout.vue** — `a-layout` + `a-layout-sider` + `a-layout-header` + `a-layout-content`
2. **HeaderBar.vue** — 折叠按钮、面包屑、主题切换、语言切换、用户下拉（退出）
3. **PageContainer.vue** — 页面容器，含标题与 `extra` 插槽

**验收标准**：折叠动画流畅；面包屑自动更新；主题切换即时生效。

---

### FE-06 登录页

**文件路径**：`src/views/login/index.vue`

**具体实现**：`a-form` 含用户名、密码、登录按钮；必填校验；提交调 `userStore.doLogin`，成功跳 `redirect` 或 `/dashboard`；失败 `message.error`。

**验收标准**：空表单显示校验错误；正确凭证登录成功；错误凭证显示提示。

---

### FE-07 数据源管理页

**文件路径**：`src/views/datasource/`

**具体实现**

1. **list.vue** — 搜索栏（类型/状态/关键词）；`a-table` 列：名称、类型 Tag、主机、数据库、状态 Switch、健康度 Badge+延迟、操作；右上角「新增数据源」
2. **components/DataSourceForm/index.vue** — 新增/编辑抽屉：ID、名称、类型、主机、端口、库名、用户名、凭证引用方式 + 值、连接池配置、只读开关、允许 Schema（Tags）；底部：取消 / 测试连接 / 保存；编辑态 ID 不可改
3. **detail.vue** — 基本信息、连接池状态、最近健康检查

**验收标准**：新增后列表刷新；编辑回填；测试连接显示成功/失败与延迟；删除有确认。

---

### FE-08 MCP 工具页

**文件路径**：`src/views/mcp-tools/`

**具体实现**

1. **index.vue** — 左侧工具列表（按数据源分组，`a-collapse`），右侧调用面板
2. **components/ToolInvoker/index.vue** — 按 JSON Schema 动态生成表单：`string`→`a-input`；`number`/`integer`→`a-input-number`；`boolean`→`a-switch`；`required` 标记；提交调 `callTool`，结果 JSON 格式化
3. **components/SchemaBrowser/index.vue** — `a-tree` 展示 Schema，点表节点看结构与采样

**验收标准**：工具按数据源正确分组；动态表单与 Schema 匹配；结果正确展示；调用历史在时间线中。

---

### FE-09 审计日志页

**文件路径**：`src/views/audit/index.vue`

**具体实现**：筛选栏（时间范围 `a-range-picker`、工具名、状态）；`a-table` 列：时间、租户、工具名、数据源、耗时、行数、状态 Tag；行展开显示参数 JSON；导出按钮下载 CSV；后端分页。

**验收标准**：筛选正确传后端；分页正常；导出内容与筛选一致。

---

### FE-10 仪表盘

**文件路径**：`src/views/dashboard/index.vue`

**具体实现**：四个统计卡片（数据源总数、活跃连接、今日调用量、平均响应时间）；ECharts 折线图（近 7 天）；数据源健康列表；近期审计事件表（最近 10 条）。

**验收标准**：图表正确渲染；数据来自后端；加载有 loading。

---

### FE-11 MCP 客户端集成

**文件路径**：`src/composables/useMCP.ts`

**具体实现**：封装 `useMCP`，transport=HTTP，URL=`VITE_MCP_BASE_URL + '/mcp'`；请求头注入 `Authorization`；暴露 `connected` / `tools` / `callTool` / `refreshTools`；卸载时断开。底层库以 `@modelcontextprotocol/sdk` 为回退（见 §1.2）。

**验收标准**：连接状态正确；工具列表与后端一致；调用结果正确返回。

---

### FE-12 系统设置与国际化

**文件路径**：`src/views/settings/` + `src/locales/`

**具体实现**

1. **settings/theme.vue** — 主题色、亮/暗模式
2. **settings/rate-limit.vue** — 全局 QPS 与按数据源 QPS（读写 BE-15 的 settings）
3. **locales/zh-CN.ts / en-US.ts** — 按模块组织（common / datasource / mcp / audit / settings）
4. 可见文本一律 `$t('key')`，禁止硬编码

**验收标准**：主题色即时生效；语言切换无需刷新；语言偏好持久化；限流配置保存后热生效。

---

## 4. 部署与运维任务

### OPS-01 后端 Dockerfile

> **v1.1 变更**：`EXPOSE` 由 `3000 15000` 改为 `3000 15020`。

```dockerfile
FROM rust:1.94-slim AS builder
WORKDIR /app
COPY . .
RUN cargo build --release --bin platform-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/platform-server /usr/local/bin/
COPY --from=builder /app/config /etc/platform/
EXPOSE 3000 3001 15020
ENTRYPOINT ["platform-server", "-f", "/etc/platform/default.yaml"]
```

### OPS-02 前端 Dockerfile

```dockerfile
FROM node:20-alpine AS builder
WORKDIR /app
RUN corepack enable
COPY package.json pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY . .
RUN pnpm build

FROM nginx:alpine
COPY --from=builder /app/dist /usr/share/nginx/html
COPY nginx.conf /etc/nginx/conf.d/default.conf
EXPOSE 80
```

### OPS-03 Docker Compose

> **v1.1 变更**：移除未定义的 `15000`；指标端口统一为 `15020`。

```yaml
services:
  backend:
    build: ./backend
    ports:
      - "3000:3000"               # 管理 API
      - "3001:3001"               # MCP Streamable HTTP
      - "127.0.0.1:15020:15020"   # Prometheus 指标，仅本机
    environment:
      - DATABASE_URL=postgres://postgres:postgres@db:5432/platform
      - PLATFORM_JWT_SECRET=${JWT_SECRET}
      - RUST_LOG=info
    volumes:
      - ./config:/etc/platform
    depends_on:
      - db

  frontend:
    build: ./frontend
    ports:
      - "8080:80"
    depends_on:
      - backend

  db:
    image: postgres:16
    environment:
      - POSTGRES_PASSWORD=postgres
      - POSTGRES_DB=platform
    volumes:
      - pgdata:/var/lib/postgresql/data

volumes:
  pgdata:
```

### OPS-04 Nginx 配置

```nginx
server {
    listen 80;
    root /usr/share/nginx/html;
    index index.html;

    location / {
        try_files $uri $uri/ /index.html;
    }

    location /api/ {
        proxy_pass http://backend:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }

    location /mcp {
        proxy_pass http://backend:3001;
        proxy_http_version 1.1;
        proxy_set_header Connection '';
        proxy_buffering off;
        proxy_cache off;
    }
}
```

### OPS-05 监控与健康检查

> **v1.1 变更**：指标前缀 `agentgateway_*` → `platform_*`；端口统一为 `15020`。

- **Prometheus**：后端在 `stats.addr`（默认 `127.0.0.1:15020`）暴露 `/metrics`，指标前缀 `platform_`，如 `platform_mcp_requests_total`、`platform_mcp_request_duration_seconds`、`platform_datasource_health`
- **健康检查**：
  - `GET /api/v1/health` → `{ "code": 0, "data": { "status": "ok" } }`
  - 数据源健康由 `DataSourceRegistry::health_check` 定时执行 `SELECT 1` 实现

### OPS-06 CI 流水线 ⭐新增

**目标**：在 CNB 上配置持续集成。

**文件路径**：`.cnb.yml`

**具体实现**

1. **后端**：`cargo fmt --check` → `cargo clippy -- -D warnings` → `cargo test`（集成测试用 testcontainers，需 Docker-in-Docker 或 service 容器）
2. **前端**：`pnpm install --frozen-lockfile` → `pnpm lint` → `pnpm build`
3. **产物**：构建后端与前端镜像并推送制品库
4. **触发**：PR 全量校验；`main` 分支额外产镜像

**验收标准**：PR 打开时自动触发；lint/build/test 任一失败则 CI 失败；`main` 推送产出镜像标签。

---

## 5. 任务依赖关系

> **v1.1 变更**：补 `BE-04 → BE-05` 边；纳入新增任务 `BE-13~BE-17` 与 `OPS-06`。

```
BE-01 (core: 类型/配置)
 ├── BE-02 (datasource: 连接池/适配器)
 │     ├── BE-04 (mcp-server: 工具定义/执行)
 │     ├── BE-07 (gateway: 路由/联邦)
 │     ├── BE-09 (storage: 元数据 CRUD)
 │     └── BE-14 (datasource: Vault/K8s 解析器)        ⭐新增
 ├── BE-03 (sql-guard)
 │     └── BE-04
 ├── BE-08 (auth: JWT/RBAC/密码)
 │     ├── BE-06 (middleware: JWT/限流/审计)
 │     │     └── BE-05 (transport: stdio/HTTP)
 │     └── BE-13 (middleware: API Key/OAuth2)          ⭐新增
 │           └── (并入认证链，作用于 BE-05/BE-10)
 ├── BE-11 (hot-reload) ← BE-01
 ├── BE-12 (cli) ← BE-02 + BE-09
 ├── BE-15 (storage: settings) ← BE-09                 ⭐新增
 └── BE-16 (gateway: 外部 MCP 联邦) ← BE-09 + BE-07    ⭐新增

BE-10 (admin api) ← BE-02 + BE-04 + BE-07 + BE-08 + BE-09 + BE-15 + BE-16

BE-05 + BE-10 ──┐
BE-11 + BE-12 ──┼──▶ BE-17 (platform-server: 二进制组装) ⭐新增
BE-13..BE-16 ───┘

后端全部 ──▶ OPS-01 / OPS-03 / OPS-05

FE-01 (infra)
 ├── FE-02 (api layer)
 │     ├── FE-03 (stores)
 │     │     ├── FE-04 (router) ── FE-05 (layout)
 │     │     ├── FE-06 (login) ← FE-04
 │     │     ├── FE-07 (datasource)
 │     │     ├── FE-08 (mcp tools) ← + FE-11
 │     │     ├── FE-09 (audit)
 │     │     ├── FE-10 (dashboard)
 │     │     └── FE-12 (settings/i18n)
 │     └── (FE-02 供 FE-03~FE-12 复用)
 └── FE-11 (mcp client)

FE-12 ──▶ OPS-02 / OPS-04
全部 ──▶ OPS-06 (CI)
```

---

## 6. 关键约束与注意事项

> **v1.1 变更**：新增第 9~12 条（语句超时、认证链统一、指标命名、二进制单一入口）。

1. **连接池**：在 `main`（BE-17）中创建一次，经 `with_state` 注入 Axum。**禁止**在请求处理中创建连接池；**禁止**用 `Arc` / `Mutex` 包裹 `sqlx::Pool`（其自身即 Clone 引用计数句柄）。
2. **SQL 安全**：所有用户输入 SQL 必须经 `validate_readonly` 校验。校验基于 AST，不依赖正则；拒绝多语句、写操作、危险函数。
3. **凭证**：禁止配置文件中存明文密码。`credential_ref` 必须引用外部存储（Env / Vault / K8s Secret）。`Inline` 仅限本地测试，生产配置出现即报错。
4. **MCP 工具宏**：`#[mcp_tool]` 生成的 struct 必须派生 `JsonSchema`；字段注解用 `#[json_schema(...)]`。
5. **前端 Token**：开发阶段用 localStorage；生产应评估 `httpOnly` Cookie。401 自动清 Token 并跳登录。
6. **工具名前缀**：多数据源 / 联邦场景下格式为 `<target_name>_<tool_name>`，避免冲突。
7. **配置热重载**：用 `ArcSwap` 原子替换；校验失败保留旧配置。
8. **审计日志**：每次 MCP 工具调用必须记录租户 ID、工具名、数据源 ID、耗时、结果行数、状态。
9. **语句级超时**（v1.1）：除 `acquire_timeout` 外，每次查询必须设语句超时，默认 `mcp.query_timeout_secs`。
10. **认证链统一**（v1.1）：JWT / API Key / OAuth2 必须走同一条 `composite_auth` 链，注入统一 `TenantContext`，下游不感知认证方式。
11. **指标命名**（v1.1）：所有指标前缀 `platform_`，端口 `15020` 仅回环。
12. **单一二进制入口**（v1.1）：只允许 `platform-server` 作为服务入口，其余 crate 均为库。
13. **MCP SDK 用法**（v1.1，联网核对）：`rust-mcp-sdk` 2.0 **无 `full` feature**，需显式列特性；工具用 `#[mcp_tool(name, description)]` + `#[derive(JsonSchema)]` + `tool_box!` 注册，**不要**自定义 `McpTool` trait；`JsonSchema` 用 SDK 自带派生，**不要**引入 `schemars`；服务器处理器实现 `McpServerHandler`。
14. **工具链**（v1.1，联网核对）：Rust **≥ 1.94**（MSRV 由 `sqlx` 0.9 决定），基础镜像 `rust:1.94-slim`。

---

## 7. 全局技术决策

> **v1.1 新增**：集中定义 v1.0 中分散、矛盾的口径，冲突时以本节为准。

| 决策项 | 结论 |
|---|---|
| **管理 API 端口** | `3000`——`/api/v1/*`（Axum 服务） |
| **MCP HTTP 端口** | `3001`——`/mcp`，由 `rust-mcp-sdk` 内置 **Hyper** 服务器提供。与管理 API **分开监听**（SDK 的 HTTP 服务器不是 Axum，不复用同一 Router） |
| **指标端口** | `15020`——仅绑定 `127.0.0.1`，前缀 `platform_` |
| **废弃端口** | `15000`（v1.0 遗留，语义不明，移除） |
| **二进制入口** | 唯一 `platform-server`（crate `platform-server`，`src/main.rs`） |
| **数据库** | 平台元数据库 PostgreSQL 16；被代理的数据源支持 PG / MySQL / SQLite |
| **认证方式** | JWT（默认）、API Key（`X-API-Key`）、OAuth2（OIDC + JWKS），统一认证链 |
| **MCP 传输** | stdio（本地 CLI/Agent）、Streamable HTTP（`/mcp`，浏览器/远程 Agent） |
| **工具命名** | `<target_name>_<tool_name>`，单目标时允许裸名 |
| **结果限制** | 1000 行 / 5MB / `mcp.query_timeout_secs` 秒 |
| **配置来源** | 启动配置：`config/default.yaml`（可热重载）；运行时设置：`settings` 表（BE-15） |
| **工具链** | Rust ≥ **1.94**（MSRV 由 `sqlx` 0.9 决定），基础镜像 `rust:1.94-slim` |
| **MCP SDK** | `rust-mcp-sdk` **2.0**（Hyper HTTP 服务器；无 `full` feature） |

---

*数据库 MCP 服务与 MCP 网关平台 · 开发任务规格书 v1.1 · 供开发 Agent 执行*
