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

export default defineConfig({
  testDir: './e2e',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  workers: process.env.CI ? 1 : undefined,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : [['list']],
  timeout: 30_000,
  expect: { timeout: 5_000 },
  use: {
    baseURL: BASE_URL,
    trace: 'on-first-retry',
    screenshot: 'only-on-failure',
    video: 'retain-on-failure',
    actionTimeout: 10_000,
    locale: 'zh-CN',
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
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
