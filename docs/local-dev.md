# DataAIGateway 本地开发运行手册

> 汇总「从零把前后端跑起来」的完整步骤，按 2026-10-15 在 CNB 云开发沙箱的实际验证整理。
> 部署制品镜像见 README §A；跨模块接口约定见 [`interfaces.md`](./interfaces.md)；进度见 [`progress.md`](./progress.md)。

## 0. 组件与端口

| 组件 | 地址 | 说明 |
|---|---|---|
| 管理 API | `0.0.0.0:3000` | `/api/v1/*`，启动时自动执行迁移 |
| MCP Streamable HTTP | `0.0.0.0:3001` | `/mcp` |
| Prometheus 指标 | `127.0.0.1:15020` | `/metrics`，默认仅回环 |
| 前端 Vite dev | `0.0.0.0:5173` | 代理 `/api`→3000、`/mcp`→3001 |
| PostgreSQL | `localhost:5432` | 元数据库 `platform` |

## 1. 前置依赖（一次性）

| 组件 | 版本 | 用途 |
|---|---|---|
| Rust | **1.94**（`backend/Cargo.toml` 的 `rust-version` 下限）+ `clippy`、`rustfmt` | 后端编译 |
| Node | ≥ 20（建议 24 LTS） | 前端构建；`pnpm` 经 `corepack` 启用 |
| 原生构建依赖 | `build-essential pkg-config libssl-dev cmake perl` | `openssl-sys`、`aws-lc-sys` 等 |
| PostgreSQL | 16 | 平台元数据库 |
| Docker | ≥ 24 | 起 PostgreSQL；集成测试用 testcontainers |

```bash
# Debian/Ubuntu：原生依赖
apt-get update && apt-get install -y --no-install-recommends \
  build-essential pkg-config libssl-dev cmake perl ca-certificates curl git

# Rust 1.94 + 组件
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.94
export PATH="$HOME/.cargo/bin:$PATH"
rustup component add clippy rustfmt

# pnpm（经 corepack）
corepack enable pnpm && pnpm --version
```

## 2. 起 PostgreSQL

```bash
docker run -d --name dataai-pg \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=platform \
  -p 5432:5432 postgres:16
# 等待就绪
until docker exec dataai-pg pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done
```

与 `config/default.yaml` 默认值 `postgres://postgres:postgres@localhost:5432/platform` 一致；表结构由后端启动时自动迁移，无需手工建表。

## 3. 生成 .env

```bash
cp .env.example .env
sed -i "s|^JWT_SECRET=.*|JWT_SECRET=$(openssl rand -hex 32)|" .env
sed -i "s|^MASTER_KEY=.*|MASTER_KEY=$(openssl rand -base64 32)|" .env
```

> ⚠️ `platform-server` **不会自动读取 `.env`**：`cargo run` 时必须把密钥导入进程环境；只有 docker compose 会从 `.env` 注入。
> `MASTER_KEY` 必须是 base64 解码后恰好 32 字节，否则后端 fail-fast 拒绝启动；`JWT_SECRET` 少于 16 字符或命中占位词同样拒绝启动（`interfaces.md §19.3a`）。

## 4. 后端

### 4.1 一次性构建

```bash
cd backend
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -p platform-server -p platform-cli
```

### 4.2 常规启动（注入密钥）

```bash
cd backend
set -a; . ../.env; set +a
PLATFORM_JWT_SECRET="$JWT_SECRET" PLATFORM_MASTER_KEY="$MASTER_KEY" \
  RUST_LOG=info ./target/debug/platform-server -f ../config/default.yaml
```

### 4.3 开发推荐：watch 模式（改代码自动重编译重启）

```bash
cargo install cargo-watch          # 一次性
cd backend && set -a; . ../.env; set +a
PLATFORM_JWT_SECRET="$JWT_SECRET" PLATFORM_MASTER_KEY="$MASTER_KEY" RUST_LOG=info \
  cargo watch -x "run -p platform-server -- -f ../config/default.yaml"
```

- 保存 `backend/**/*.rs` 即自动「重编译 → 重启」，无需手工操作。
- watch 只监视源码改动，**不监视 `.env` / `config/*.yaml`**；改这两者需 `touch` 源码触发，或重启 watch。

## 5. 创建登录账号

平台不内置账号，首次用 `platform-cli` 建：

```bash
cd backend
./target/debug/platform-cli user add \
  --database-url "postgres://postgres:postgres@localhost:5432/platform" \
  --tenant default --username admin --password "<你的密码>" --role admin
```

## 6. 前端

```bash
cd frontend
pnpm install --frozen-lockfile
pnpm dev
```

远程容器（CNB 云开发）经代理访问时，Vite 8 的 Host 校验会拦截，放行方式：

```bash
__VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS=.cnb.run pnpm dev
```

## 7. 验证

```bash
# 首页经代理可达
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:5173/
# 登录（成功返回 code=0 与 JWT）
curl -s -X POST http://127.0.0.1:5173/api/v1/auth/login \
  -H "Content-Type: application/json" \
  -d '{"username":"admin","password":"<你的密码>"}'
# 指标
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:15020/metrics
```

## 8. 停止全部本地服务

```bash
pkill -f "cargo watch"                    # 停 watch（连带后端进程）
pkill -f "target/debug/platform-server"   # 若非 watch 启动
pkill -f "vite"                           # 停前端 dev server
docker stop dataai-pg                     # 停 PostgreSQL（保留容器与数据）
```

## 9. 常见问题

| 现象 | 原因 / 处理 |
|---|---|
| 后端启动即 `invalid configuration` 并退出 | `PLATFORM_JWT_SECRET` / `PLATFORM_MASTER_KEY` 缺失、JWT 密钥少于 16 字符或为占位词、base64 非法或解码 ≠ 32B（fail-fast） |
| 改了后端代码不生效 | 后端无热重载，需重编译重启；用 §4.3 watch 模式 |
| 前端报 `Blocked request ... not allowed` | Vite Host 校验；按 §6 放行 `__VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS` |
| 登录无账号 | 用 §5 建号 |
| 数据源连不上 | 前端数据源列表点「测试连接」看失败原因，或看后端日志 |
| 背景进程随命令返回被回收 | 云开发沙箱中 `nohup ... &` 不持久，改用工具的后台任务方式 |

## 10. 环境差异记录（CNB 云开发沙箱）

2026-10-15 实测，本沙箱（Debian 13，`CNB_*` 环境变量）**已具备** Node 24 / npm / corepack / Docker、
**Rust 1.94 工具链**（`~/.cargo/bin`，含 `cargo-watch`）与原生构建依赖（gcc / cmake / perl / pkg-config）；
**未安装** `psql`（PostgreSQL 用 Docker 起，见 §2）与 **ripgrep（`rg`）**——脚本中请用 `grep`。
若为全新环境，仍请按 §1 补齐依赖后再按 §2–§7 启动。

### 10.1 Docker 端口白名单（影响 testcontainers 集成测试）

本沙箱**只放行固定白名单宿主端口**。2026-10-15 实测：

- 可达：`3000` / `3001` / `5173` / `15020` / `5432` / `8080`；
- 不可达：`-p 0:5432`（随机→32771）、`-p 55432:5432`、容器 bridge IP `172.18.x:5432` —— 均连接超时。

白名单在**平台层（CNB 沙箱）**，`.cnb.yml` 无 `ports` 配置，**仓库侧改不了**，属硬环境限制。

**影响**：`cargo test -- --ignored` 的 testcontainers 用例（PG/MySQL/Vault）默认把容器发布到**随机端口** → 被拦 → `connect to seed: PoolTimedOut` / vault `StartupTimeout`。这是**环境限制，非代码缺陷**（在允许随机端口的常规 Docker 宿主上本可跑通）。

**本地绕过（仅验证，勿提交）**：给套件的 `Postgres/Mysql/HashicorpVault::default()` 加 `.with_mapped_port(<白名单端口>, <容器端口>.tcp())`，并 `--test-threads=1` 串行运行（testcontainers 0.27.3 支持 `with_mapped_port`）；跑完 `git restore` 还原测试文件。

**已落地的方案（2026-10-28 起）**：`backend/crates/platform-datasource/tests/support/mod.rs` 提供 `with_optional_port(image, port, ENV)` —— `PLATFORM_TESTCONTAINERS_<X>_PORT` 有值就映射到该白名单端口，没值仍用随机端口。CI 的 `container-tests` 已注入 `PLATFORM_TESTCONTAINERS_HOST=127.0.0.1` 与 `PLATFORM_TESTCONTAINERS_{PG,MYSQL,VAULT}_PORT=5432/8080/3001`；本地照设这两个变量即可，**不需要再改测试文件**。
