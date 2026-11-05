import { defineConfig, devices } from '@playwright/test'

/**
 * Playwright e2e 配置（t24 / optimization-plan §4.2）。
 *
 * 默认：自动起前端 dev server（vite，严格端口），并假定后端已在
 * 3000(管理 API) / 3001(MCP) / 15020(metrics) 运行；后端未起时用例会自行 skip。
 *
 * 若要跑在已部署环境：设置 E2E_BASE_URL（此时不再自动起 dev server）。
 * 端口：E2E_PORT（默认 5173）。其它账号：E2E_USER / E2E_PASSWORD。
 */
const PORT = Number(process.env.E2E_PORT ?? 5173)
const BASE_URL = process.env.E2E_BASE_URL ?? `http://localhost:${PORT}`
const reuse = !process.env.CI && !process.env.E2E_BASE_URL

/**
 * CI worker 数由 `.cnb.yml` 的 e2e stage 按用例数计算后经 E2E_WORKERS 传入：
 * 每 20 个 test 1 个 worker（至少 1）。未设置时保持单 worker。
 */
const ciWorkers = (() => {
  const raw = Number(process.env.E2E_WORKERS)
  return Number.isFinite(raw) && raw > 0 ? Math.floor(raw) : 1
})()

export default defineConfig({
  testDir: './e2e',
  // 同一文件内的用例共享后端状态（如 17 的两条设置写入会互相覆盖），
  // 多 worker 下必须保持文件内顺序；文件之间仍并行。
  fullyParallel: false,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  workers: process.env.CI ? ciWorkers : undefined,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : [['list']],
  // 3 workers 并行时后端/PG 排队会拉长单次交互；放宽交互与断言窗口，
  // 避免正常慢请求被当成失败（用例本身仍保持严格断言）。
  timeout: 45_000,
  expect: { timeout: 15_000 },
  use: {
    baseURL: BASE_URL,
    trace: 'on-first-retry',
    screenshot: 'only-on-failure',
    video: 'retain-on-failure',
    actionTimeout: 20_000,
    locale: 'zh-CN',
  },
  // 02 注册的数据源是 04/05/10/11 的前置（否则这些用例会静默 skip）。
  // 并行时不能靠文件执行顺序，改为 setup project 显式串行：先跑 02，再并行其余。
  projects: [
    { name: 'setup', testMatch: /02-datasource\.spec\.ts/ },
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
      dependencies: ['setup'],
      testIgnore: [/02-datasource\.spec\.ts/, /14-tenant-login\.spec\.ts/],
    },
    {
      // 14 会连续制造登录失败（未知租户/错误口令），而登录限速键是 (IP, username) 且
      // 10 次/分钟；与其它用例的 admin 登录并行会互相打成 429。放到最后单独跑。
      name: 'login',
      use: { ...devices['Desktop Chrome'] },
      testMatch: /14-tenant-login\.spec\.ts/,
      dependencies: ['chromium'],
    },
  ],
  webServer: process.env.E2E_BASE_URL
    ? undefined
    : {
        command: `pnpm dev --port ${PORT} --strictPort`,
        url: BASE_URL,
        timeout: 60_000,
        reuseExistingServer: reuse,
        stdout: 'ignore',
        stderr: 'pipe',
      },
})
