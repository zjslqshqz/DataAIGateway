# DataAIGateway 开发计划 v5（MCP 服务拆分）

> 制定日期：2026-10-30 · 基线：`main@ef6ea1c`
> 定位：**故障域拆分**，不铺新功能面。把 MCP 从「同进程三监听」拆成可独立运行、独立重启、独立扩缩的角色，同时保留单进程 `all` 模式作为回滚路径。
> 证据标注：**已验证** = 本批读码核对过（附 `路径:行号`）；**待复核** = 实施前须再核。

---

## 0. 一句话结论

现状是**一个进程、三个监听、一个故障域**：MCP 监听一出问题，管理 API 和指标一起退出，容器整体重启；而 3001 没有任何探针，"僵而不死"根本发现不了。要彻底解决，必须让 MCP 变成**独立进程**，而这会把现在靠"同一个 `Arc` 共享内存"维持的一致性，全部变成**跨进程一致性问题**——这是本计划的真正难点，也是分波次推进的原因。

## 1. 现状核对（已验证）

| # | 事实 | 证据 |
|---|---|---|
| 1 | 三个监听是 `select!` 的**平级分支**，任一方结束即整个 `main` 返回 | `backend/crates/platform-server/src/main.rs:394-398` |
| 2 | MCP 传输层出错只 `warn!`，任务随后**正常返回**，`select!` 立刻命中 → 进程退出且退出码 0（日志末尾是 `stopped cleanly`，极易误判） | `main.rs:366-374`、`main.rs:400` |
| 3 | 子进程退出 → entrypoint 立刻 TERM 另一个（nginx），容器整体退出 | `deploy/entrypoint.sh:18-31` |
| 4 | k8s 只有 3000 的探针，**3001 无 liveness/readiness** | `deploy/k8s/deployment.yaml:139-152` |
| 5 | 管理 API 内嵌 `Arc<McpRouter>`，REST 镜像端点与 MCP 端口**共用同一执行栈**（同进程、同 governor、同策略快照） | `platform-admin/src/state.rs:38-43`、`main.rs:283-306` |
| 6 | 工具策略 / 角色授权是**内存快照**，靠 `PUT /api/v1/mcp/tools/{name}/policy` 原地刷新；跨进程后这条路径失效 | `main.rs:186-207` |
| 7 | 外部联邦的刷新挂在管理端 handler（`POST/DELETE /api/v1/mcp/external`），跨进程后管理端摸不到 MCP 侧的联邦表 | `main.rs:310-311` |
| 8 | 限流（QPS）/ 日配额 / 审计在 `ToolGovernor` 一处实现，被两条面共用；拆开后会出现**两个计数器** | `main.rs:229-241` |
| 9 | 会话事务（§20.5）是**进程内内存态**，天然只能属于执行面 | `main.rs:209-227` |
| 10 | 单副本 + `Recreate`，重启窗口内服务全断 | `deploy/k8s/deployment.yaml:45`、`platform-server/src/main.rs` 装配注释 |
| 11 | 生产是**单镜像单容器**（tini + entrypoint + platform-server + nginx）；dev compose 才有 3 容器 | `deploy/Dockerfile.allinone:107-109`、`deploy/entrypoint.sh` |

## 2. 目标与非目标

**目标**

1. MCP 崩溃/僵死**不影响**管理 API；管理 API 崩溃也不影响已建立的 MCP 会话（除共享 DB）。
2. 两个角色各自有可判定的探针，能区分"进程活着"与"依赖可用"。
3. 发布产物仍是**一个多架构镜像**，不增加构建时长与制品数量。
4. `--role=all` 保留，行为与今天一致，作为灰度与回滚路径。
5. 对外契约（REST/MCP 的路径、错误码、鉴权）**零变更**，只新增内部接口。

**非目标（本计划不做）**

- 不做多副本一致性（迁移仍走 Job，事务仍绑单实例）。
- 不做 MCP 无状态化 / 会话外置（Sticky 由 Service 层解决，见 §7）。
- 不改 MCP 协议版本、不改工具集与 SQL 守卫逻辑。
- 不引入消息队列 / 服务网格；进程间只用 HTTP + 服务令牌。

## 3. 方案选型

| 方案 | 做法 | 结论 |
|---|---|---|
| A. 任务级重启 | `mcp_server` 异常时在进程内重启该 tokio task | 挡住"崩溃带崩全局"，但**挡不住 panic 之外的僵死**（accept 活着但不响应），也解决不了独立扩缩；改动小，可作为过渡 |
| **B. 单镜像多角色** | 同一二进制 `--role=api\|mcp\|all`，部署时起两个容器/Deployment | **采用**。构建产物不变，故障域真正隔离，探针可分离，回滚只需换回 `all` |
| C. 两个独立镜像 | api / mcp 各一个 Dockerfile | 构建翻倍、版本易漂移，收益与 B 相同，否决 |

**决策 B**，理由：发布链路（tag_push 两个架构 + manifest + SBOM + trivy）已固化在单镜像上，B 不触碰它。

## 4. 目标架构

### 4.1 进程与端口

```
容器 A（role=api）                     容器 B（role=mcp）
 platform-server --role=api             platform-server --role=mcp
   ├ 3000  admin API  /api/v1/*           ├ 3001  MCP Streamable HTTP /mcp
   ├ 15020 /metrics (role="api")          ├ 15020 /metrics (role="mcp")
   └ 3002  /internal/*（仅内网）           └ 3002  /internal/*（仅内网）
 nginx 8080（A 内）：SPA + /api → 127.0.0.1:3000
                     /mcp → mcp-svc:3001（跨容器）
```

- nginx 仍只在 api 容器里；`/mcp` 的 upstream 由 `127.0.0.1:3001` 改为**可配置 upstream**（compose 用服务名，k8s 用 Service DNS，`all` 模式仍是回环）。
- 3002 只监听回环/集群内，**不经 nginx 暴露**。

### 4.2 状态归属（本计划的核心表）

| 状态 | api | mcp | all | 同步方式 |
|---|---|---|---|---|
| 平台 DB 连接 | ✅ | ✅ | ✅ | 各自持有（配置分角色池大小） |
| 数据源注册表 + 连接池 | ✅（precheck / 健康） | ✅（执行面） | ✅ | 各自 reconcile，同 30s 节拍 |
| 工具策略 `PolicyStore` | 只读渲染 | ✅ 决策 | ✅ | DB 轮询 30s + `/internal/reload` |
| 角色授权 `GrantStore` | 只读渲染 | ✅ 决策 | ✅ | 同上 |
| 限流 / 配额 / 审计 `ToolGovernor` | ❌ | ✅ | ✅ | 单点归 MCP，避免双计 |
| 联邦 `FederationBackend` | ❌ | ✅ | ✅ | 管理端写 DB → 调 `/internal/reload` |
| 会话事务 | ❌ | ✅ | ✅ | 进程内，不跨 |
| `McpCatalog` | 只读（resources/prompts 列表） | ✅ | ✅ | 各自构建，同源 DB |
| 迁移 / bootstrap admin | ✅ | ❌ | ✅ | mcp 强制 `PLATFORM_SKIP_MIGRATE=1` |
| 审计保留清理 / 事务 reaper | ❌（交给 mcp） | ✅ | ✅ | 单点，避免双跑 |

### 4.3 REST 镜像端点怎么办（关键决策）

`/api/v1/mcp/tools`、`/tools/{name}/call`、`/resources`、`/prompts/*`、`/sql/precheck` 目前直接调进程内 `McpRouter`。

**决策**：
- `list` 类（tools / resources / prompts）：api 进程用**本地只读视图**直接渲染（需要 `McpCatalog` + 策略快照 + 注册表，均为只读），不引入网络跳转；
- `call` / `render` / `precheck` 中**会真正执行工具**的：api 进程**转发**到 mcp 的内部端点，携带服务令牌 + 已鉴权身份（tenant / user / role / api_key_id），由 mcp 侧执行并回传；
- 理由：执行必须只有一处，否则限流/配额/审计双计。只读列表多拷贝一份快照没有一致性风险（30s 窗口可接受，且与今天"PUT 后原地刷新"的差异被记录）。

### 4.4 内部接口（新增，不对外）

| 方法/路径 | 用途 | 鉴权 |
|---|---|---|
| `POST /internal/tools/{name}/call` | api → mcp 执行工具 | `X-Internal-Token`（共享密钥）+ 身份头 |
| `POST /internal/reload` | 策略/授权/联邦变更后立即刷新 | 同上 |
| `GET /internal/health` | 进程存活（liveness） | 无 |
| `GET /internal/ready` | DB + 池 + 快照就绪（readiness） | 无 |

`all` 模式下 api 直接本地调用，`/internal/*` 只监听回环、可关闭。

## 5. 契约变更（先冻结再动码）

| 契约位置 | 变更 | 兼容性 |
|---|---|---|
| `interfaces.md` §31（自检端点） | 新增 `GET /internal/ready`、`/internal/health` 的响应形状；明确 readiness 只代表本角色 | 新增，不改既有字段 |
| `interfaces.md` 新增 §32「MCP 服务角色与内部调用」 | 角色枚举、内部令牌头、身份透传字段、错误映射（内部 5xx → 对外 503 `UpstreamUnavailable`） | 新增 |
| `interfaces.md` §18.3（联邦） | 明确刷新与执行的**唯一 owner 是 mcp 角色** | 语义澄清 |
| 对外 REST/MCP | **零变更** | — |

## 6. 配置模型变更

```yaml
server:
  role: all            # all | api | mcp（新增；缺省 all，行为不变）
  addr: "0.0.0.0:3000"
  internal_addr: "127.0.0.1:3002"   # 新增，仅 api/mcp 分离时使用
  upstream_mcp: "127.0.0.1:3001"    # 新增：api 侧转发目标（all 模式=回环）
internal:
  token: "${PLATFORM_INTERNAL_TOKEN}"  # 新增，分离模式必填，缺失即启动失败
```

校验规则（启动期 fail-fast）：`role=api` 时 `upstream_mcp` 必填且不得等于自身；`role=mcp` 时禁止迁移（见 §4.2）。

## 7. 部署变更

| 对象 | 改动 |
|---|---|
| `deploy/entrypoint.sh` | 按 `PLATFORM_ROLE` 决定是否起 nginx；退出语义改为"本角色进程退出即本容器退出" |
| `deploy/nginx.allinone.conf` | `/mcp` upstream 模板化（envsubst 或 build arg 生成的 conf） |
| `docker-compose.yml` | 新增 `mcp` 服务（同镜像、`PLATFORM_ROLE=mcp`、仅内网端口）；`app` 置 `PLATFORM_ROLE=api`；healthcheck 分别打 `/internal/health` |
| `deploy/k8s/` | 新增 `deployment-mcp.yaml` + `service-mcp.yaml`（ClusterIP、仅 3001）；`deployment.yaml` 置 `role=api`，删掉 3001 暴露 |
| `deploy/helm/` | values 增 `mcp.enabled/replicas/resources`；模板条件渲染第二个 Deployment/Service；`hpa.yaml` 支持对 mcp 单独扩 |
| `deploy/prometheus/prometheus.yml` | 两个抓取目标，`role` 标签区分 |
| NetworkPolicy | api ↔ mcp 的 3002/3001 互访放行；mcp 不暴露 Ingress |

> 兼容策略：`role=all` 下所有模板退化为今天的单容器形态，helm 升级不产生第二个 Pod。

## 8. 分波实施

### P0 契约与配置（不动行为）
- 冻结 §31 / 新增 §32；`config.rs` 加 `role`/`internal_*` 字段与校验；CLI 加 `--role`（与配置文件二选一，CLI 优先）。
- 验收：`cargo test -p platform-server` 全绿；缺省 `all` 行为不变（e2e 原样通过）；新增配置校验反向用例（`role=api` 缺 `upstream_mcp` → 启动失败）。

### P1 装配拆分（同进程，先分函数）
- 把 `main.rs` 拆成 `assemble_common()` / `serve_api()` / `serve_mcp()`；`role=all` 走合并路径，`role=api|mcp` 走分开路径。
- 关键点：`select!` 改为按角色的 `try_join!`，**all 模式下仍然"任一方挂 → 整体退"**（保持现状语义，避免混改）。
- 验收：all 模式 e2e 全绿；单测覆盖角色分支；`main.rs` 减重后 clippy `-D warnings` 通过。

### P2 进程间调用与一致性
- 实现 §4.4 内部端点 + 服务令牌 + 身份透传；api 的执行类镜像端点改为转发。
- 策略/授权：mcp 侧 30s 轮询 DB（复用 `load_table`）；管理端写库后调 `/internal/reload`（失败只 `warn`，不阻断管理操作）。
- 联邦刷新归 mcp；api 不再构建 `FederationBackend`。
- 反向用例：把 `/internal/reload` 的鉴权去掉 → 未带令牌的调用必须 401（用例变红即证明有效）；改策略后 30s 内 mcp 生效（集成用例，真 PG）。

### P3 部署与探针
- entrypoint / nginx / compose / k8s / helm / prometheus 按 §7 落地。
- 新探针：api 用 `/api/v1/system/check`（不变），mcp 用 `/internal/ready`。
- 验收：`docker compose config`、`helm template` 三形态、`kubeconform -strict` 全过；拆分形态下 `curl :8080/api/v1/health` 与 `curl :8080/mcp` 均可用。

### P4 故障注入与收尾
- e2e 增故障注入用例（见 §9.3）；文档回改（`progress.md` §2 架构图、§5.3 流水线、§7 已知限制）；`all` 模式退役计划：保留 ≥1 个发布周期后另开 PR 删除。

## 9. 验证矩阵

### 9.1 代码级（每波）
`cargo fmt --all --check` + `clippy --workspace --all-targets -D warnings` + `check --workspace --all-targets` + `cargo test --workspace`。

### 9.2 集成级
- **真 PG16**（`TEST_DATABASE_URL`）：策略/授权跨进程刷新、配额跨进程累计不双计、审计落库归属正确；进 `db-tests`，不许 mock。
- **拆分形态 e2e**：起 api + mcp 两进程，跑现有 14 个 Playwright spec（前端只打 8080，路径不变，应零改动通过）。

### 9.3 故障注入（本计划的核心验收）
| 场景 | 期望 |
|---|---|
| `kill -9` mcp 进程 | `/api/v1/health` 仍 200；`/mcp` 返回 502/503；mcp 容器自动重启 |
| `kill -9` api 进程 | `/mcp` 仍可用（容器 B 不受影响）；`/api` 不可用并重启 |
| mcp 卡死（`SIGSTOP` / 注入 hang） | `/internal/ready` 超时 → Pod NotReady → 摘流量；**不重启**；恢复后自动 Ready |
| 内部令牌错配 | 转发请求 401/503，**日志不得回显令牌** |
| 双进程同时改策略 | 两进程视图在 30s 内收敛（用例断言最终一致） |

### 9.4 部署静态校验
`docker compose config` ×2、`helm lint/template` 三形态、`kubeconform -strict`、NetworkPolicy 反向用例（不放行 3002 → 用例必须报错）。

## 10. 风险与回滚

| 风险 | 影响 | 对策 |
|---|---|---|
| 内部身份透传被伪造 | 越权执行工具 | 仅监听回环/ClusterIP + 共享令牌 + **服务端不复用客户端可设置的身份头**（由 api 用自己的密钥签发短期票据，mcp 校验签名与有效期） |
| 数据源连接池翻倍 | 目标库连接数 ×2 | 配置分角色池上限（`api.datasource.pool_max` 默认取 mcp 的 1/2），部署前用 `SHOW max_connections` 核算 |
| 策略/授权 30s 窗口不一致 | 短时越权或越权拒绝 | `/internal/reload` 立即刷新为主，轮询兜底；窗口写进 `progress.md` 已知限制 |
| 指标双源、看板口径变化 | 告警误判 | 指标统一加 `role` 标签，告警规则按 role 聚合 |
| 拆开后整体可用性反而下降（多一跳） | 延迟 +1 跳 | 只读端点不转发；执行类端点转发仅限管理端，MCP 客户端直连 3001 不经 api |
| 回滚 | — | `PLATFORM_ROLE=all` + 单容器模板，一个环境变量回到今天形态；镜像不变，无需重新构建 |

## 11. 遗留与不做

- **不解决**多副本下的事务/Sticky 问题：mcp 多副本时会话事务必须粘同一 Pod，由 Service `sessionAffinity: ClientIP` 兜底，写入已知限制。
- **不解决**管理端只读列表 30s 窗口（可选择后续加 `/internal/snapshot` 推送）。
- **不做**独立镜像、服务网格、gRPC 内部调用。

## 12. 验收定义（DoD）

1. 拆分形态下 §9.3 五个故障注入用例全绿，且都有"去掉改动就变红"的反向验证记录；
2. 拆分与 `all` 两种形态的 e2e 均全绿；
3. `docker compose config` / `helm template` / `kubeconform` 全过；
4. `docs/progress.md` §2 架构图、§5.3 流水线、§7 已知限制同批更新；
5. 生产切换有回滚演练记录（`all` 回退耗时与命令）。
