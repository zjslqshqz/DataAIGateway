# DataAIGateway

面向 AI Agent 的数据库接入与管理平台：注册数据源即自动暴露为 MCP 工具，并提供统一 MCP 网关、认证授权、限流审计与可视化管理界面。

- 规格书：[`docs/dev-spec-v1.1.md`](docs/dev-spec-v1.1.md)
- 跨模块接口约定：[`docs/interfaces.md`](docs/interfaces.md)
- 本地开发运行手册（从零跑起前后端）：[`docs/local-dev.md`](docs/local-dev.md)
- 升级与数据迁移（已上线客户）：[`docs/upgrade-data-migration.md`](docs/upgrade-data-migration.md)
- CI 调教手册（条件机制 / 发布链路 / 排查）：[`docs/ci-playbook.md`](docs/ci-playbook.md)

## 目录

| 路径 | 说明 |
|---|---|
| `backend/` | Rust workspace（9 个 crate）：核心 / 数据源 / MCP 工具 / 认证 / 存储 / 网关 / 管理 API / 主程序 / CLI |
| `frontend/` | Vue 3 + TypeScript + Ant Design Vue 管理界面 |
| `deploy/` | 单镜像制品的构建文件（Dockerfile / nginx / entrypoint） |
| `config/` | 默认配置 `default.yaml` |
| `.cnb.yml` | CI：PR 全量校验；**推送 Tag 才**构建并发布多架构镜像（main 普通 push 不发布） |

## 部署形态（单节点 / 多节点）

**默认是单节点**：一个 `platform-server` 进程同时提供管理 API（3000）、MCP（3001）与指标（15020），即 `runtime.role=all`。`docker-compose.yml`、手写 k8s 清单与 Helm 缺省值都是这个形态。

需要时可按下面的矩阵切换，但**多节点必须显式开启**：

| 形态 | 开启方式 | 适用 | 已验证 / 边界 |
|---|---|---|---|
| **单节点（缺省）** | 无需配置（`role=all`、`replicas: 1`） | 绝大多数部署 | 无 standby；k8s 下 liveness 同时探 3000+3001，卡死会重启容器（期间 API 与 MCP 一起短暂不可用）；compose 的 healthcheck 只标 `unhealthy`，需外部 watcher（如 autoheal）才会重启 |
| **控制面 N 副本** | Helm `autoscaling.enabled=true`（审计卷需 RWX） | 管理 API 扩容 | 代码支持，**未做端到端验证**；限流/配额按副本计 ⇒ N 副本 ≈ N × 配置；后台仅审计清理是单写者 |
| **数据面主备** | Helm `dataPlane.enabled=true` | MCP 高可用 | 已实测（Docker + 真 PG16）：崩溃 **4s** 接管、假死 **~29s** 接管；节点失联 / 锁会话被长期保留未覆盖 |
| **全量多节点** | 同时开上面两个 | 大流量 + MCP 高可用 | 叠加上述两条边界；真集群尚未执行（§7 #64） |

状态归属刻意保持简单：可变状态只有**一个写者**（PG 咨询锁），读侧按版本号在 **30s** 内收敛；不引入 Redis / Kafka / NATS。控制面只写库，数据面 1 active + 1 standby，两者之间**没有内部 RPC**。

选择建议：默认单节点；只有需要 MCP 不断流时才开数据面主备；控制面多副本仅在 API 成为瓶颈、且能接受「限流按副本放大」时开启。

细节：多副本前置条件与限流口径见下文「多副本支持边界（开 HPA 前必读）」；契约见 `docs/interfaces.md §34 / §35`；验证记录见 `docs/progress.md` §7 #63–#65。

## 快速开始

### A. 用制品镜像部署（推荐，默认方式，无需源码/构建）

制品是**一个即开即用的镜像**：内置前端静态站点 + 后端 API/MCP + nginx 反向代理。
同时提供 **amd64 与 arm64** 两种架构（多架构 manifest，`docker pull` 自动选择）。

部署只需两个文件：`docker-compose.yml` 与 `.env.example`（复制为 `.env`）：

```bash
cp .env.example .env          # 必填：JWT_SECRET（≥16 字符，openssl rand -hex 32）与 MASTER_KEY；按需改 APP_IMAGE/APP_TAG
docker compose up -d          # 直接拉取并运行制品镜像（+ PostgreSQL）
```

- 管理界面：`http://<host>:8080`
- MCP 端点（Streamable HTTP）：`http://<host>:8080/mcp`
- MCP 鉴权：`Authorization: Bearer <API Key>`（`pk_` 前缀，在「Agent 密钥」页或 `platform-cli api-key issue` 签发；明文仅创建时显示一次），也接受平台 JWT
- 指标：`http://127.0.0.1:15020/metrics`（仅本机）

> **自定义域名访问 MCP**：rmcp 有 DNS-rebinding 防护，默认只接受 loopback `Host`。用 `ai.scduan.com` 这类域名经反代访问时，须在 `.env` 设 `PLATFORM_MCP_ALLOWED_HOSTS=ai.scduan.com`（逗号分隔可多个），否则 MCP 返回 403（与令牌无关）。
>
> **时区**：在 `.env` 设 `PLATFORM_TIMEZONE=Asia/Shanghai`（IANA 名称，缺省 `UTC`），重启容器生效。它只决定「自然日边界」与展示（配额/用量日桶、保留 cutoff、归档/备份文件名、前端时间列），不改已存的时间点；非 UTC 切换当天的日桶会有一次边界变化。
>
> **特权写默认关闭**：`execute_statement` 需要 §20 的四道门全部满足（全局开关、数据源 `write_enabled`、调用者 `db:write`、显式策略）。Docker 可用 `PLATFORM_MCP_PRIVILEGED_WRITE_ENABLED=true` 打开第一道，其余仍在控制台逐项配置；会话事务另由 `PLATFORM_MCP_SESSION_TRANSACTIONS_ENABLED` 控制（多副本保持关闭）。
>
> **数据库密码**：默认用内置 `db`（`postgres/postgres`）。要换密码，在 `.env` 设 `POSTGRES_PASSWORD`，应用的 `DATABASE_URL` 会自动跟随；**已有数据卷不会因改环境变量而改角色密码**（需 `docker compose exec db psql -U postgres -c "ALTER USER postgres PASSWORD '<新密码>';"`，或删卷重建）。用外部 PostgreSQL 时在 `.env` 设 `DATABASE_URL` 覆盖。详见 `.env.example`。

镜像启动时**自动执行数据库迁移**并创建默认租户。升级只需换镜像：

```bash
docker compose pull && docker compose up -d
```

容器入口会先做启动检查（等待数据库可达、打印 schema 状态），随后由平台在监听端口前执行迁移；迁移失败、或库的 schema 高于当前镜像时，进程会**拒绝启动**并在日志给出原因（不会带着旧 schema 对外服务）。生产升级前先备份，步骤与回滚见 [`docs/upgrade-data-migration.md`](docs/upgrade-data-migration.md)。

首次部署后创建一个用户即可登录：

```bash
# 用 backend/ 的 platform-cli（连同一个数据库）
cargo run -p platform-cli -- user add \
  --database-url 'postgres://postgres:postgres@<db-host>:5432/platform' \
  --tenant default --username admin --password '<你的密码>' --role admin
```

### B. 本地源码运行（开发）

> 需要本机完整 toolchain；若想「零 toolchain」，见 §D 开发镜像。
> 完整、可复制的分步手册（含 watch 模式与停止命令）见 [`docs/local-dev.md`](docs/local-dev.md)。

#### B.1 前置依赖（一次性）

| 组件 | 版本 / 包 | 用途 |
|---|---|---|
| Rust | **1.94**（`backend/Cargo.toml` 的 `rust-version` 下限）+ `clippy`、`rustfmt` | 后端编译 |
| Node | ≥ 20（建议 24 LTS） | 前端构建；`pnpm` 经 `corepack` 启用 |
| 原生构建依赖 | `build-essential pkg-config libssl-dev cmake perl` | `openssl-sys`（native-tls）、`aws-lc-sys`（jsonwebtoken） |
| PostgreSQL | 16 | 平台元数据库 |
| Docker | ≥ 24（仅测试需要） | 集成测试的 testcontainers（`cargo test`） |

```bash
# Debian/Ubuntu 示例
apt-get update && apt-get install -y --no-install-recommends \
  build-essential pkg-config libssl-dev cmake perl ca-certificates curl git
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.94
rustup component add clippy rustfmt
corepack enable pnpm
```

#### B.2 起 PostgreSQL

```bash
docker run -d --name dataai-pg \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=platform \
  -p 5432:5432 postgres:16
```

与 `config/default.yaml` 默认 `postgres://postgres:postgres@localhost:5432/platform` 一致；**表结构与迁移由后端启动时自动执行**，无需手工建表。

#### B.3 生成 `.env`

```bash
cp .env.example .env
sed -i "s|^JWT_SECRET=.*|JWT_SECRET=$(openssl rand -hex 32)|" .env
sed -i "s|^MASTER_KEY=.*|MASTER_KEY=$(openssl rand -base64 32)|" .env
```

> ⚠️ `platform-server` **不会自动读取 `.env`**：`cargo run` 时必须把密钥导入进程环境（见 B.4）；只有 docker compose 会从 `.env` 注入。

#### B.4 启动

```bash
# 后端：加载密钥后按 config 启动（API :3000 / MCP :3001 / 指标 :15020）
cd backend
set -a; . ../.env; set +a
PLATFORM_JWT_SECRET="$JWT_SECRET" PLATFORM_MASTER_KEY="$MASTER_KEY" \
  cargo run -p platform-server -- -f ../config/default.yaml

# 前端：Vite dev server（默认 0.0.0.0:5173，代理 /api→3000、/mcp→3001）
cd frontend
pnpm install
pnpm dev
```

首次登录需要账号，用 `platform-cli` 创建（见 §A 末尾示例）。

环境变量约定（含覆盖规则）见 `docs/interfaces.md` §7，常用：

| 变量 | 作用 |
|---|---|
| `DATABASE_URL` | 平台元数据库（覆盖 `config/default.yaml` 的 `database.url`） |
| `PLATFORM_JWT_SECRET` | JWT 签名密钥，必填（fail-fast） |
| `PLATFORM_MASTER_KEY` | 数据源凭证加密主密钥（base64 32B），必填（fail-fast）；`.env` 里写 `MASTER_KEY` 即注入 |
| `PLATFORM_SERVER_ADDR` | 管理 API 监听地址（默认 `0.0.0.0:3000`） |
| `PLATFORM_MCP_HTTP_ADDR` | MCP 监听地址（默认 `0.0.0.0:3001`） |
| `PLATFORM_MCP_ALLOWED_HOSTS` | MCP 入口 `Host` 白名单（逗号分隔；默认 `localhost,127.0.0.1,::1`）。**自定义域名/反向代理必须加入实际域名，否则 MCP 返回 403（与令牌无关）** |
| `PLATFORM_STATS_ADDR` | 指标监听地址（默认 `127.0.0.1:15020`） |
| `PLATFORM_AI_SESSION_ENABLED` | **AI 助手总开关**（默认 `false`）；关闭时 `/api/v1/ai/*` 返回 **404 `ai_session_disabled`** |
| `PLATFORM_AI_ENABLED` + `PLATFORM_AI_BASE_URL` / `MODEL` / `API_KEY` | OpenAI 兼容模型；未配置时会话可创建/管理，但发送消息返回 **409 `ai_not_configured`** |
| `PLATFORM_AI_ALLOW_DATA_TOOLS` | 允许 AI 调用 `execute_query` / `sample_data`（默认 `false`） |
| `PLATFORM_AI_ALLOW_WRITE_TOOLS` | 允许 AI 写工具（还需消息级确认与 §20 四重门，默认 `false`） |
| `PLATFORM_AI_REASONING_EFFORT` | 推理模型思考强度 `low\|medium\|high\|minimal`（可选，透传 `reasoning_effort`） |
| `PLATFORM_AI_SEND_TEMPERATURE` | 是否发送 `temperature=0`（默认 `true`；推理模型拒绝该参数时设 `false`） |

> **AI 助手默认关闭**：compose 部署在 `.env` 设置 `PLATFORM_AI_SESSION_ENABLED=true`（及模型四项）后 `docker compose up -d` 重建容器；
> Helm 部署在 `values.yaml` 的 `config` 中加 `ai: { session_enabled: true }`，模型相关变量用 `extraEnv` 注入。

#### 主密钥 `PLATFORM_MASTER_KEY`（数据源凭证加密）

平台用**一个平台级主密钥**加密所有数据源的账号密码（AES-256-GCM，AAD 绑定数据源 `id`）。
它不同于数据源密码本身：数据源可以加任意多个，主密钥只需一把，且**不入库**——因此“拖库”不等于业务库密码泄露。

- **格式**：base64 编码的 **32 字节**。生成：`openssl rand -base64 32`
- **注入**：`.env` 里填 `MASTER_KEY=<值>`，compose 以 `PLATFORM_MASTER_KEY` 注入容器。
- **fail-fast**：缺失 / base64 非法 / 解码后长度 ≠ 32B 时**拒绝启动**；不自动生成、不降级为明文。
- **备选来源**：`PLATFORM_MASTER_KEY_FILE` 指向密钥文件（内容 `trim` 后 base64 解码须恰好 32B）；来源优先级 **KEY（非空）→ FILE**。
- ⚠️ **切勿提交真实值到仓库**；更换主密钥会使已入库密文无法解密，轮换用 `platform-cli credential reencrypt --from-version N`（见 `docs/interfaces.md` §9.5）。

#### B.5 对外访问（远程容器，如 CNB 云开发）

- 服务须监听 `0.0.0.0`（`vite.config.ts` 与 `config/default.yaml` 默认已是）。
- CNB 端口代理形如 `https://<token>-<port>.cnb.run`，`<token>` 取自环境变量 `CNB_VSCODE_PROXY_URI`（例如 Vite 5173 → `https://<token>-5173.cnb.run`）。
- **Vite 8+ 默认校验 Host**，经代理访问会被拦（`Blocked request. This host ... is not allowed`）。免改源码的放行方式（前缀点匹配所有子域）：

  ```bash
  __VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS=.cnb.run pnpm dev
  ```

- 前端已把同源 `/api`、`/mcp` 代理到容器内后端，故**只需对外暴露 5173 一个端口**。

#### B.6 常见问题

| 现象 | 原因 / 处理 |
|---|---|
| 后端启动即 `invalid configuration` 并退出 | `PLATFORM_JWT_SECRET` / `PLATFORM_MASTER_KEY` 缺失、**JWT 密钥少于 16 字符或为占位词**、base64 非法或解码 ≠ 32B（fail-fast，见上方主密钥小节与 `docs/interfaces.md §19.3a`） |
| 前端报 `Blocked request ... not allowed` | Vite Host 校验；按 B.5 放行 |
| 登录无账号 | 用 `platform-cli user add` 建号（§A 末尾） |
| 数据源连不上 | 前端数据源列表点「测试连接」看失败原因，或看后端日志 |

### C. 本地源码编排（从源码构建镜像，需要完整仓库）

```bash
cp .env.example .env
docker compose -f docker-compose.dev.yml up -d
```

### D. 开发镜像（Vite dev server + 后端，含 HMR）

`deploy/Dockerfile.dev` 打出的镜像在**同一容器**内同时跑 Vite dev server 与后端，
无需本机安装 Rust/Node/pnpm。

> **注意**：dev 镜像**不由 CI 发布**（main 流水线只产出 `latest` 与 `<commit>` 的单镜像制品）。
> 需要时请本地构建——`docker-compose.dev.yml` 会自动构建，或手动：
> `docker build -f deploy/Dockerfile.dev -t app:dev .`

```bash
# 本地构建：docker build -f deploy/Dockerfile.dev -t app:dev .
docker run --rm -p 5173:5173 -p 3000:3000 -p 3001:3001 \
  -e DATABASE_URL='postgres://postgres:postgres@host.docker.internal:5432/platform' \
  -e PLATFORM_JWT_SECRET='<secret>' \
  -e PLATFORM_MASTER_KEY="$(openssl rand -base64 32)" \
  -e PLATFORM_STATS_ADDR=0.0.0.0:15020 \
  -v "$PWD/frontend/src:/app/frontend/src" \
  app:dev
```

- 界面（Vite + HMR）：`http://localhost:5173`；`vite.config.ts` 已把 `/api`→3000、`/mcp`→3001 代理到**同容器**内的后端。
- 挂载 `frontend/src` 后改前端代码即时热更新；**改后端源码需重建镜像**（镜像内预编译了 debug 二进制）。
- 后端源码改动较频繁时，仍建议用下面的「本地源码运行」（原生 toolchain）。

## k8s / Prometheus 部署

> 两条等价路径：**手写清单** `deploy/k8s/`（Deployment / Service / Job / PVC / NetworkPolicy / Ingress）与 **Helm chart** `deploy/helm/dataaigateway/`（CI5b-3 起，支持 HPA）。抓取与告警在 `deploy/prometheus/`。不含 PostgreSQL（数据库请用托管实例或自建集群，通过 DSN 接入）。
> CI5b-1a 起镜像以**非 root**（UID/GID 10001）运行，容器内 nginx 监听 **8080**；CI5b-2 起再叠加**只读根 + 审计归档 PVC + NetworkPolicy 白名单 + 单条 Ingress**。
> CI5b-3 起**迁移不再由应用启动时执行**：改由 `job-migrate.yaml`（或 chart 的 pre-install/pre-upgrade hook）跑 `platform-cli db migrate`，应用侧带 `PLATFORM_SKIP_MIGRATE=1`，这也是多副本 / HPA 的前提（见 §2.4）。

### 1. 准备镜像与密钥

```bash
# 1) 构建并推送镜像（单镜像 = 前端静态资源 + 后端）
docker build -f deploy/Dockerfile.allinone -t <registry>/<repo>/app:<tag> .
docker push <registry>/<repo>/app:<tag>

# 2) 创建命名空间与密钥（值不落盘；不要用 secret.example.yaml 的占位值直接上线）
kubectl create namespace dataaigateway
kubectl -n dataaigateway create secret generic dataaigateway-secrets \
  --from-literal=jwt-secret="$(openssl rand -base64 48)" \
  --from-literal=master-key="$(openssl rand -base64 32)" \
  --from-literal=database-url="postgres://<user>:<password>@<db-host>:5432/platform"
```

`master-key` **必须是 base64 编码的 32 字节**，否则后端 fail-fast 拒绝启动；`jwt-secret` 任意足够长的随机串。

### 2. 应用清单

按依赖顺序 apply（**PVC 必须先于 Deployment**，否则 Pod 会因卷未绑定卡在 Pending）：

```bash
kubectl apply -f deploy/k8s/namespace.yaml
kubectl apply -f deploy/k8s/configmap.yaml
# 密钥见 §1（命令行 create secret，值不落盘）；若改用 secret.example.yaml，先替换占位值再 apply
kubectl apply -f deploy/k8s/pvc.yaml
# 迁移（CI5b-3 起）：跑完再上应用；应用带 PLATFORM_SKIP_MIGRATE=1，只校验不迁移
kubectl apply -f deploy/k8s/job-migrate.yaml
kubectl -n dataaigateway wait --for=condition=complete job/app-migrate --timeout=600s
kubectl apply -f deploy/k8s/deployment.yaml
kubectl apply -f deploy/k8s/service.yaml
kubectl apply -f deploy/k8s/networkpolicy.yaml
kubectl apply -f deploy/k8s/ingress.yaml

# 首次部署：把 deployment.yaml 里的 image 占位换成实际镜像
kubectl -n dataaigateway set image deploy/app app=<registry>/<repo>/app:<tag>

kubectl -n dataaigateway rollout status deploy/app
kubectl -n dataaigateway get pods,svc,pvc,ingress,networkpolicy
```

- `configmap.yaml` 就是 `config/default.yaml`，挂在容器 `/etc/platform/default.yaml`；数据库地址与 JWT 密钥只从环境变量（Secret）注入，文件里只有 `${DATABASE_URL}` / `${PLATFORM_JWT_SECRET}` 占位。
- `configmap.yaml` 的 `audit.archive_dir` 指向 PVC 挂载点 `/var/lib/dataaigateway/audit`——这是**租户级联删除**（`DELETE /api/v1/tenants/{id}?cascade=true`）的前置条件，为空时接口直接返回 409。
- 改 ConfigMap 后需重启才生效：`kubectl -n dataaigateway rollout restart deploy/app`。
- 单副本 + `strategy: Recreate`：手写清单仍是单副本形态。迁移已由 `job-migrate.yaml` 前置完成，应用以 `PLATFORM_SKIP_MIGRATE=1` 启动：**校验 schema，落后即启动失败**（不会带病对外服务）。重复 apply Job 前先 `kubectl delete job app-migrate --ignore-not-found`（Job 的 spec 基本不可变）。
- 探针走容器内 `3000/api/v1/health`（不经 nginx），就绪 / 存活阈值保持简单。
- 首次建管理员：把密码加进 Secret 的 `bootstrap-admin-password` 键（可选键，缺省跳过）。

#### 2.1 安全上下文与只读根

容器级：`runAsNonRoot: true` + `runAsUser/runAsGroup: 10001`（与镜像 `USER platform` 一致）+ `allowPrivilegeEscalation: false` + `capabilities.drop: [ALL]` + **`readOnlyRootFilesystem: true`**。
Pod 级：`fsGroup: 10001`（让卷对 10001 组可写）+ `seccompProfile.type: RuntimeDefault`。

根文件系统只读后，所有需要写的位置都由卷提供（缺一个就会启动失败，排查时先看这里）：

| 容器内路径 | 卷 | 用途 |
|---|---|---|
| `/var/lib/dataaigateway/audit` | PVC `dataaigateway-audit`（5Gi, RWO） | 审计归档 CSV：保留清理先归档再删；租户级联删除的前置条件 |
| `/tmp` | emptyDir | nginx `pid` 与全部 `*_temp_path`（CI5b-1a 已从 /var 迁出）、运行时临时文件 |
| `/var/log/nginx` | emptyDir | nginx access / error log |
| `/var/cache/nginx` | emptyDir | 预留：将来某类缓存放回该目录 |
| `/var/lib/nginx` | emptyDir | 发行版默认状态目录（防御性挂载） |

- `/etc/platform` 由 ConfigMap **只读**挂载覆盖，无需可写。
- 审计归档卷是 `ReadWriteOnce`：`replicas: 1` + `strategy: Recreate` 下同一时刻只有一个 Pod 挂载，RWO 足够；但**扩副本前必须先换存储方案**。
- 归档目录持久化后记得纳入备份（PVC 快照或定期 `kubectl cp` 导出）。

#### 2.2 NetworkPolicy（入站白名单）

networkpolicy.yaml 选中 app Pod 后**默认拒绝全部入站**，只放两条：

| 来源 | 端口 | 用途 |
|---|---|---|
| namespace ingress-nginx | 8080（容器 nginx） | 外部流量经 Ingress 进来 |
| namespace monitoring | 15020 | Prometheus 抓 /metrics |

- 匹配用的是 kubernetes.io/metadata.name 标签，**Kubernetes 1.21+ 会自动给每个 Namespace 打上**，无需手工加；集群更老或改过标签策略时才需要补。
- ingress-nginx / monitoring 是**示例命名空间名**，请按集群实际改名并同步本文件。
- 控制器是**直连 Pod IP**，所以规则针对容器端口 8080，不是 Service 的 80。
- **出站不限制**：后端要连集群外 PostgreSQL、集群 DNS、Vault 等，锁 egress 需要同步维护 DB/DNS 白名单，误配会直接连不上库；出站收口留待后续单独评估。
- **kubelet 探针**：多数 CNI 不把 kubelet→Pod 的健康检查计入 NetworkPolicy；若用 Cilium 等按策略执行的实现，探针会被拒 → Pod 反复重启。文件里留了注释掉的 ipBlock 规则（填节点/Pod 网段），命中时启用即可。

#### 2.3 Ingress 与 TLS

ingress.yaml 是**单条占位**入口：host dataaigateway.example.com → Service app:80 → 容器 nginx 8080。上线前必须替换三处：

```bash
# 1) 域名：改 spec.rules[0].host 与 spec.tls[0].hosts
# 2) IngressClass：kubectl get ingressclass 后改 spec.ingressClassName
# 3) TLS 证书：用 cert-manager，或手工创建 secret 后填 spec.tls[0].secretName
kubectl -n dataaigateway create secret tls dataaigateway-tls \
  --cert=fullchain.pem --key=privkey.pem
```

- 注解 proxy-buffering: off + proxy-read-timeout/send-timeout: 3600 是给 /mcp（SSE 长连接）用的：ingress-nginx 默认 60s 读超时会掐断长连接，与镜像内 nginx 的配置保持一致。
- 只暴露 80/443 这条路；/metrics(15020) **不**经 Ingress，由 Prometheus 在集群内直连 Pod。

#### 2.4 Helm chart 与 HPA（CI5b-3，2026-10-27）

> 手写清单与 chart **二选一**（避免两套真相）；新部署建议直接用 chart。

```bash
helm upgrade --install dataaigateway deploy/helm/dataaigateway \
  -n dataaigateway --create-namespace \
  --set image.repository=<registry>/<repo>/app --set image.tag=<tag> \
  --set ingress.host=app.example.com \
  --set persistence.audit.storageClassName=<sc>
```

- 资源名与手写清单对齐（Deployment / Service / HPA 都是 `app`，ConfigMap `app-config`，PVC `app-audit`，迁移 Job `app-migrate`）；从手写清单迁移时想复用旧审计卷，传 `--set persistence.audit.existingClaim=dataaigateway-audit`。
- 迁移 Job 是 `pre-install,pre-upgrade` hook：失败则整次发布中止；应用模板自动注入 `PLATFORM_SKIP_MIGRATE=1`，且配置/Secret 变更通过 checksum 注解自动滚动（手写清单要手动 `rollout restart`）。
- `secrets.existingSecret` 默认指向 `dataaigateway-secrets`（与手写清单同一套）；`secrets.create=true` 只建议用于本地演示（值会进 Helm release 记录）。

**多副本支持边界（开 HPA 前必读）**

生产缺省是**单副本**（`replicaCount: 1` + `strategy: Recreate`）。扩副本前须同时满足下面三条，否则行为与单副本不一致：

1. **审计归档卷必须 ReadWriteMany**：RWO 卷跨节点挂载会 Multi-Attach。chart 在 `autoscaling.enabled=true` + `accessMode=ReadWriteOnce` 时直接渲染失败（模板 `fail` 守卫），CI 里有对应反向用例。没有 RWX 存储类就保持单副本。
2. **后台循环：只有审计清理是单写者**：v5 P1（#185）起，审计保留清理由 PG 咨询锁选主、全集群单写者；数据源池对账 / 会话事务 reaper / 联邦刷新**按设计每副本各跑一份**，用于让本副本的进程内状态在一个 30s 周期内收敛（幂等，不是缺陷）。~~所有后台循环各跑一份~~（2026-11-01 前的旧描述）已不成立。
3. **限流与配额是进程内计数**：N 个副本时全局实际上限 ≈ **N × `rate_limit.global_qps`**，且扩缩容会重置令牌桶。需要严格全局 QPS 时只能保持单副本，或按「目标值 / N」下调该配置；共享令牌桶（PG / Redis）属 v5 非目标、**尚未排期**。会话事务（`mcp.session_transactions_enabled`）同理是进程内存态，多副本必须保持关闭。

> 数据面（`role=data`）恒为 **1 active + 1 standby**（PG 咨询锁 `dataaigateway:dataplane`），不随本 Deployment 的 HPA 扩缩。完整口径见 `docs/progress.md` §7 #63。
>
> 数据面 liveness 是**leader 感知**的：standby（`/system/check` 503）直接判健康，leader 还要求 3001 在 3s 内应答。因此「MCP 假死但进程还在」会在约 30s 内被重启、锁释放、standby 接管（实测 SIGSTOP → 24s 判死、29s 接管，见 §7 #65）。

`autoscaling.enabled=false`（默认）时 chart 与手写清单行为一致：`replicas: 1` + `strategy: Recreate`。

#### 2.5 真集群冒烟（执行前提清单）

> **状态（2026-11-04）：暂缓**。当前开发环境无可用集群与 `kubectl` / `helm`，本清单尚未在真集群执行；静态部分（`helm lint/template` + `kubeconform` + `promtool`）已由 CI 覆盖。恢复条件与暂缓范围见 `docs/progress.md` §7 #64。

静态校验（`helm lint/template` + `kubeconform -strict` 按 k8s 1.31 schema + `promtool`）已在 CI 覆盖，**只剩运行时行为**必须在真集群验证：Pod 能否调度、只读根下卷是否够用、NetworkPolicy 会不会把 kubelet 探针拒掉、HPA 实际扩缩。

跑之前请按 **`deploy/k8s/SMOKE-TEST.md`** 对一遍前提（集群版本 / StorageClass / metrics-server / RWX / 镜像需含 `platform-cli` / Secret 三个必需 key / CNI 探针白名单），里面按「前提 → 步骤 → 判定标准 → 已知坑 → 结果记录表」组织，命令可直接复制。

### 3. 访问与自检

```bash
# 走 Ingress（DNS 指向入口 LB，或本地 hosts 解析到 LB IP）
curl -s https://dataaigateway.example.com/api/v1/health

# 或本地临时转发：Service 端口 80 → 容器 nginx 8080
kubectl -n dataaigateway port-forward svc/app 8080:80
curl -s http://127.0.0.1:8080/api/v1/health

# 指标
kubectl -n dataaigateway port-forward svc/app 15020:15020
curl -s http://127.0.0.1:15020/metrics | head
```

- 外部入口只有 Ingress 这一条；networkpolicy.yaml 生效后，集群内其它命名空间**不能**直连 Pod 的 8080/15020（这是预期行为，排查连通性时先看策略）。

### 4. Prometheus 抓取与告警

```bash
# 在集群内运行（targets 为 Service app:15020）
prometheus --config.file=deploy/prometheus/prometheus.yml

# 或用容器（挂载配置目录；rule_files 相对配置文件目录解析）
docker run --rm -p 9090:9090 \
  -v "$PWD/deploy/prometheus:/etc/prometheus:ro" \
  prom/prometheus:v2.54.1 --config.file=/etc/prometheus/prometheus.yml
```

- 抓取目标：`app:15020`；跨命名空间改为 `app.dataaigateway.svc.cluster.local:15020`。
- 指标端口默认只绑 `127.0.0.1`，清单已用 `PLATFORM_STATS_ADDR=0.0.0.0:15020` 覆盖（compose 同理），否则 Prometheus 抓到 connection refused。
- 告警规则见 `deploy/prometheus/alerts.yaml`，全部基于现有指标：

| 告警 | 条件 | 级别 |
|---|---|---|
| `DataAIGatewayDown` | 抓取失败 5m | critical |
| `DatasourceUnhealthy` | `platform_datasource_health == 0` 持续 5m | warning |
| `McpErrorRateHigh` | `outcome="error"` 占比 > 5%（10m） | warning |
| `McpP99LatencyHigh` | `platform_mcp_request_duration_seconds` P99 > 5s（10m） | warning |
| `AuditPurgeStalled` | 曾清理过但 24h 无删除（1h） | warning |

- `AuditPurgeStalled` 只在 `platform_audit_purged_total` **曾经增长过**时才会触发——默认 `retention_days: 0` 不清理，直接判 `rate()==0` 会永久误报。

### 5. compose 侧的硬化（同批改动）

`docker-compose.yml` / `docker-compose.dev.yml` 的每个服务都加了：

- `restart: unless-stopped`、`stop_grace_period`（应用 30s、PostgreSQL 60s）；
- `logging` 轮转（`json-file`，10MB × 3）；
- `deploy.resources.limits`（非 swarm 模式下 compose 也会应用）。

端口只有一处变化：`docker-compose.yml` 的 `app` 从 `8080:80` 改为 `8080:8080`（镜像非 root，容器内 nginx 监听 8080）；宿主机端口不变，环境变量语义未变，`docker compose config` 可静态校验。`docker-compose.dev.yml` 的 `frontend` 是**另一个**独立 nginx 镜像（`frontend/nginx.conf`），仍是 `8080:80`，不受影响。

## 构建制品镜像

```bash
docker build -f deploy/Dockerfile.allinone -t dataaigateway/app:latest .
docker run --rm -p 8080:8080 \
  -e DATABASE_URL='postgres://postgres:postgres@host.docker.internal:5432/platform' \
  -e PLATFORM_JWT_SECRET='<secret>' \
  -e PLATFORM_MASTER_KEY="$(openssl rand -base64 32)" \
  dataaigateway/app:latest
```

## 调试 / 测试

| 想要 | 做法 |
|---|---|
| 更详细的日志 | `.env` 里 `RUST_LOG=debug`（或 `platform_server=debug,platform_admin=debug`），`docker compose up -d` 重建容器 |
| 看容器日志 | `docker compose logs -f app` |
| 数据源连不上 | 前端数据源列表点「测试连接」，会显示失败原因；或看 `docker compose logs app` |
| 用「env」型凭证 | 把密码按**前端表单里填的变量名**写进 `.env`（compose 会把 `.env` 变量注入容器），例如 `PROD_PG_PASSWORD=xxxx`，然后 `docker compose up -d` |

> 「env」型凭证需要变量存在于**平台服务进程**的环境里。容器部署时，写在 `.env` 即可（compose 已注入）。
> 若变量是在数据源创建**之后**才加进 `.env`，需要 `docker compose up -d` 重建容器让后端重新读取。

## 端口

| 端口 | 用途 |
|---|---|
| 8080 | 容器内 nginx：SPA + `/api`、`/mcp` 反向代理（非 root 运行，宿主机同样映射 8080） |
| 3000 | 管理 API `/api/v1/*` |
| 3001 | MCP Streamable HTTP `/mcp` |
| 15020 | Prometheus 指标 `/metrics`（默认仅回环） |

## 测试

```bash
cd backend && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
cd frontend && pnpm install --frozen-lockfile && pnpm lint && pnpm build
```

并发压测（本地执行，**不进 CI**）：见 `docs/load-test.md`——含 Docker 环境、压测脚本、难度递增/并发扫描基线与「0 panic / 0 超时」通过标准。

## 已知限制

服务端使用官方 `rmcp` 3.x，`2024-11-05 / 2025-03-26 / 2025-06-18 / 2025-11-25 / 2026-07-28` 均可连接（自动协商）；`2025-06-18` 会话按建立时的身份钉租户。联邦客户端同样走 `rmcp`，出站优先探测 `2026-07-28`、不可用时回退 `2025-06-18`。详见 `docs/interfaces.md` §6.1 / §18.3。
