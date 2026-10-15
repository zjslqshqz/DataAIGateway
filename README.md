# DataAIGateway

面向 AI Agent 的数据库接入与管理平台：注册数据源即自动暴露为 MCP 工具，并提供统一 MCP 网关、认证授权、限流审计与可视化管理界面。

- 规格书：[`docs/dev-spec-v1.1.md`](docs/dev-spec-v1.1.md)
- 跨模块接口约定：[`docs/interfaces.md`](docs/interfaces.md)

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

```bash
# 后端（需要本机 PostgreSQL）
cd backend && cargo run -p platform-server -- -f ../config/default.yaml
# 前端
cd frontend && pnpm install && pnpm dev
```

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

## 构建制品镜像

```bash
docker build -f deploy/Dockerfile.allinone -t dataaigateway/app:latest .
docker run --rm -p 8080:80 \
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
| 80 | 容器内 nginx：SPA + `/api`、`/mcp` 反向代理（部署时映射为 8080） |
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
