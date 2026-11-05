import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { APIRequestContext } from '@playwright/test'

/**
 * 用量页（interfaces §24）：此前只有 `GET /api/v1/usage` 与仪表盘卡片，没有独立页面。
 *
 * 用真实调用造数（建数据源 → REST 调 `list_tables` 两次），再断言：
 * 总量、按工具、按数据源三个口径都计入；切到 90 天窗口后仍能读回。
 */

const DATASOURCES_PATH = '/api/v1/datasources'
const USAGE_PATH = '/api/v1/usage'

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

function auth(token: string) {
  return { Authorization: 'Bearer ' + token }
}

async function createDatasource(request: APIRequestContext, token: string, id: string) {
  const res = await request.post(DATASOURCES_PATH, {
    headers: auth(token),
    data: {
      id,
      name: `e2e ${id}`,
      db_type: 'postgres',
      host: '127.0.0.1',
      port: 5432,
      database: 'postgres',
      username: 'postgres',
      password: 'postgres',
    },
    failOnStatusCode: false,
  })
  expect(res.status(), 'POST /api/v1/datasources 应为 200').toBe(200)
}

async function removeDatasource(request: APIRequestContext, token: string, id: string) {
  await request.delete(`${DATASOURCES_PATH}/${id}`, {
    headers: auth(token),
    failOnStatusCode: false,
  })
}

/**
 * 用量计数只在工具配了 `daily_quota` 时累加（Governor 的 fast path 不为未配置工具写库）。
 * 先置一个足够大的配额，再调两次，才能让 `tool_usage_daily` 真正有数。
 */
async function setDailyQuota(request: APIRequestContext, token: string, id: string, quota = 5) {
  const name = `${id}_list_tables`
  const res = await request.put(`/api/v1/mcp/tools/${encodeURIComponent(name)}/policy`, {
    headers: auth(token),
    data: { enabled: true, daily_quota: quota },
    failOnStatusCode: false,
  })
  expect(res.status(), `PUT ${name} 的 daily_quota 应为 200`).toBe(200)
}

/** 通过 REST 镜像调一次工具：这条调用会同时进审计与 `tool_usage_daily`。 */
async function callListTables(request: APIRequestContext, token: string, id: string) {
  const name = `${id}_list_tables`
  const res = await request.post(`/api/v1/mcp/tools/${encodeURIComponent(name)}/call`, {
    headers: auth(token),
    data: { arguments: {} },
    failOnStatusCode: false,
  })
  expect(res.status(), `调用 ${name} 应为 200`).toBe(200)
}

test('用量页：真实调用计入总量与排行，切窗口后仍可见', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 登录令牌').toBeTruthy()

  const id = uniqueId('e2e-usage')
  await createDatasource(request, token!, id)

  try {
    await setDailyQuota(request, token!, id)
    await callListTables(request, token!, id)
    await callListTables(request, token!, id)

    // 先按接口口径核对，避免 UI 断言把后端问题误报成页面问题
    const api = await request.get(`${USAGE_PATH}?days=7`, { headers: auth(token!) })
    expect(api.status(), 'GET /api/v1/usage 应为 200').toBe(200)
    const apiBody = (await api.json()) as {
      data: {
        total: number
        by_tool: Array<{ name: string; calls: number }>
        by_datasource: Array<{ name: string; calls: number }>
      }
    }
    expect(apiBody.data.total, '总调用量应包含刚才的 2 次').toBeGreaterThanOrEqual(2)
    // 用量按「裸工具名」聚合（数据源维度在 by_datasource 里），不是 `<id>_list_tables`
    const toolBucket = apiBody.data.by_tool.find((x) => x.name === 'list_tables')
    expect(toolBucket?.calls ?? 0, 'list_tables 应累计到 2 次').toBeGreaterThanOrEqual(2)
    expect(apiBody.data.by_datasource.map((x) => x.name)).toContain(id)

    // 页面：总量 + 两张排行表
    await uiLogin(page)
    await page.goto('/usage')
    await expect(page.locator('.page-container').first()).toBeVisible({ timeout: 15_000 })

    // 首屏是异步加载：轮询到页面把 total 渲染出来，避免读到初始 0
    await expect
      .poll(
        async () => {
          const text = await page.getByTestId('usage-total').innerText()
          return Number((text.match(/\d+/) ?? ['0'])[0])
        },
        { timeout: 15_000 },
      )
      .toBeGreaterThanOrEqual(2)
    await expect(page.getByTestId('usage-by-tool')).toContainText('list_tables')
    await expect(page.getByTestId('usage-by-datasource')).toContainText(id)
    await expect(page.getByText(/Uncaught|TypeError|Cannot read/)).toHaveCount(0)

    // 切到 90 天：窗口变化后仍能读回同一条用量
    await page.locator('.ant-radio-button-wrapper', { hasText: '90' }).click()
    await expect(page.getByTestId('usage-by-tool')).toContainText('list_tables')
    await expect(page.locator('.ant-result-error')).toHaveCount(0)
  } finally {
    await removeDatasource(request, token!, id)
  }
})
