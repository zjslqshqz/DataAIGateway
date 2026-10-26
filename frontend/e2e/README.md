# 前端 e2e（Playwright）

面向 `optimization-plan §4.2` 的端到端用例，也用于 **dev 标签镜像**（Vite dev server，浏览器入口 `5173`）的客户机真机验证。

## 运行

```bash
cd frontend
pnpm e2e:install          # 首次：安装 Chromium（含系统依赖，需 root/apt）
pnpm e2e                  # 跑全部；后端未起时数据相关用例自动 skip
pnpm e2e:ui               # 交互模式
```

默认会**自动启动前端 dev server**（`vite`，严格端口 5173），并假定后端已在
`3000`（管理 API）/ `3001`（MCP）/ `15020`（metrics）运行。后端未起时，探针 `/api/v1/health`
失败 → 相关用例 **skip**，不会误报失败。

## 环境变量

| 变量 | 作用 | 默认 |
|---|---|---|
| `E2E_BASE_URL` | 直接打已部署环境（设置后不再自动起 dev server） | `http://localhost:5173` |
| `E2E_PORT` | 本地 dev server 端口 | `5173` |
| `E2E_USER` / `E2E_PASSWORD` | 登录账号 | `admin` / `admin123` |
| `E2E_VIEWER_USER` / `E2E_VIEWER_PASSWORD` | 权限用例的 viewer 账号（不给则跳过） | — |
| `E2E_METRICS=1` | 断言 `/metrics`(15020) 含 `platform_` 指标 | 跳过 |
| `E2E_DB_CHECK=1` | 「直连 PG 断言 `credential_enc` 无明文」用例 | 跳过 |
| `E2E_TENANT2` / `E2E_TENANT2_USER` / `E2E_TENANT2_PASSWORD` | 第二租户的真实账号（多租户登录用例；不给则跳过） | — |

Vite dev server 侧（dev 镜像用）：`VITE_DEV_HOST`（默认 `0.0.0.0`）、`VITE_DEV_PORT`、
`VITE_API_TARGET`（默认 `http://localhost:3000`）、`VITE_MCP_TARGET`（默认 `http://localhost:3001`）。

## 用例覆盖（映射 §4.2）

| 文件 | 覆盖 |
|---|---|
| `01-auth.spec.ts` | 未登录守卫重定向、登录页渲染（无需后端）；登录/登出（需后端） |
| `02-datasource.spec.ts` | 新增数据源（**账号 + 密码**，P0）→ 保存 → 列表出现；编辑留空不改密码 |
| `03-encryption.spec.ts` | 响应不含明文密码、`has_password=true`（无需 DB）；PG 直连断言（`E2E_DB_CHECK`） |
| `04-mcp-tools.spec.ts` | 选工具 → 调用 → 结果渲染 → 审计出现记录 |
| `05-readonly-guard.spec.ts` | `execute_query` 输入 `DROP TABLE` → 被拒且提示明确 |
| `06-permissions.spec.ts` | viewer 无「新增数据源」入口、访问审计被拦到 `/403` |
| `07-ports.spec.ts` | `/api/v1/health`、MCP(3001) 401、`/metrics`(15020) |
| `08-test-connection.spec.ts` | 未保存即测「测试连接」，失败展示**真实原因**（PR#10 回归） |
| `09-smoke.spec.ts` | 仪表盘 / 审计 / 设置 冒烟 |
| `14-tenant-login.spec.ts` | 多租户登录：省略/空串/显式 default 等价、未知租户与口令错误的 401 逐字节一致（防租户探测）、跨租户同名账号不可登录、登录页租户框 |

## 说明

- 选择器优先用 `data-testid`（登录、数据源表单、工具面板），避免依赖文案/语言。
- 用例会**按需清理**自己创建的数据源（见 `03`）。
- 沙箱/CI 若无法装浏览器系统库，先执行 `pnpm e2e:install`（内含 `playwright install --with-deps chromium`）。
