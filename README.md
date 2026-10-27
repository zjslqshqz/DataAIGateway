# DataAIGateway

面向 AI Agent 的数据库接入与管理平台：注册数据源即自动暴露为 MCP 工具，并提供统一 MCP 网关、认证授权、限流审计与可视化管理界面。

- 规格书：[`docs/dev-spec-v1.1.md`](docs/dev-spec-v1.1.md)
- 跨模块接口约定：[`docs/interfaces.md`](docs/interfaces.md)
- 本地开发运行手册（从零跑起前后端）：[`docs/local-dev.md`](docs/local-dev.md)

## 目录

| 路径 | 说明 |
|---|---|
| `backend/` | Rust workspace（9 个 crate）：核心 / 数据源 / MCP 工具 / 认证 / 存储 / 网关 / 管理 API / 主程序 / CLI |
| `frontend/` | Vue 3 + TypeScript + Ant Design Vue 管理界面 |
| `deploy/` | 单镜像制品的构建文件（Dockerfile / nginx / entrypoint） |
| `config/` | 默认配置 `default.yaml` |
| `.cnb.yml` | CI：PR 全量校验；main 推送产出制品镜像 |

## 快速开始

### A. 用制品镜像部署（推荐，默认方式，无需源码/构建）

制品是**一个即开即用的镜像**：内置前端静态站点 + 后端 API/MCP + nginx 反向代理。
同时提供 **amd64 与 arm64** 两种架构（多架构 manifest，`docker pull` 自动选择）。

部署只需两个文件：`docker-compose.yml` 与 `.env.example`（复制为 `.env`）：

```bash
cp .env.example .env          # 必填：JWT_SECRET 与 MASTER_KEY；按需改 APP_IMAGE/APP_TAG
docker compose up -d          # 直接拉取并运行制品镜像（+ PostgreSQL）
```

- 管理界面：`http://<host>:8080`
- MCP 端点（Streamable HTTP）：`http://<host>:8080/mcp`
- 指标：`http://127.0.0.1:15020/metrics`（仅本机）

镜像启动时会自动执行数据库迁移并创建默认租户。首次部署后创建一个用户即可登录：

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
| `PLATFORM_STATS_ADDR` | 指标监听地址（默认 `127.0.0.1:15020`） |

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
| 后端启动即 `invalid configuration` 并退出 | `PLATFORM_JWT_SECRET` / `PLATFORM_MASTER_KEY` 缺失、base64 非法或解码 ≠ 32B（fail-fast，见上方主密钥小节） |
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

> 最小清单在 `deploy/k8s/`，抓取与告警在 `deploy/prometheus/`。**单副本**，不含 Ingress / Helm / HPA / PostgreSQL（数据库请用托管实例或自建集群，通过 DSN 接入）。
> CI5b-1a 起镜像以**非 root**（UID/GID 10001）运行：容器内 nginx 监听 **8080**（非特权端口），pid 与临时目录都在 `/tmp`。SBOM、Ingress/Helm/HPA、NetworkPolicy 仍留后续批次。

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

```bash
kubectl apply -f deploy/k8s/namespace.yaml
kubectl apply -f deploy/k8s/configmap.yaml
kubectl apply -f deploy/k8s/deployment.yaml
kubectl apply -f deploy/k8s/service.yaml

# 首次部署：把 deployment.yaml 里的 image 占位换成实际镜像
kubectl -n dataaigateway set image deploy/app app=<registry>/<repo>/app:<tag>

kubectl -n dataaigateway rollout status deploy/app
kubectl -n dataaigateway get pods,svc
```

- `configmap.yaml` 就是 `config/default.yaml`，挂在容器 `/etc/platform/default.yaml`；数据库地址与 JWT 密钥只从环境变量（Secret）注入，文件里只有 `${DATABASE_URL}` / `${PLATFORM_JWT_SECRET}` 占位。
- 改 ConfigMap 后需重启才生效：`kubectl -n dataaigateway rollout restart deploy/app`。
- 单副本 + `strategy: Recreate`：后端启动时会跑数据库迁移，避免两个 Pod 同时迁移。
- 探针走容器内 `3000/api/v1/health`（不经 nginx），就绪 / 存活阈值保持简单。
- securityContext：`runAsNonRoot: true` + `runAsUser/runAsGroup: 10001`（与镜像 `USER platform` 一致）+ `allowPrivilegeEscalation: false` + `capabilities.drop: [ALL]`；`readOnlyRootFilesystem` 仍为 `false`——nginx 日志与 `/tmp` 需可写，只读根留到 CI5b-2。
- 首次建管理员：把密码加进 Secret 的 `bootstrap-admin-password` 键（可选键，缺省跳过）。

### 3. 访问与自检

```bash
# 管理界面（SPA + /api + /mcp 都在 Service 的 80，转发到容器内 nginx 的 8080）
kubectl -n dataaigateway port-forward svc/app 8080:80
curl -s http://127.0.0.1:8080/api/v1/health

# 指标
kubectl -n dataaigateway port-forward svc/app 15020:15020
curl -s http://127.0.0.1:15020/metrics | head
```

对外暴露需自行加 Ingress / LoadBalancer（本批不提供）。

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

## 已知限制

`rust-mcp-sdk` 2.0 仅支持草稿协议 `2026-07-28`（握手为 `server/discover`，无 `initialize`），不兼容使用 `2025-06-18` 的旧版 MCP 客户端。详见 `docs/interfaces.md` §6.1。
