import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { APIRequestContext, Page, Response } from '@playwright/test'

/**
 * 治理能力可达性（dev-plan-v4 §3 D4）：后端已交付、前端此前没有入口的两项。
 *
 * 1) 工具策略页 `daily_quota`（interfaces.md §10.2）：显式 0 前端拦截（后端也会 400），
 *    正数保存后回读一致，留空 = 不限额。
 * 2) 设置页 `rate_limit.per_datasource_qps = 0`（progress.md §3.4）：0 可保存并回读为 0，
 *    即「关闭按数据源限流」。
 *
 * 两条都走真实管理 API + UI；配额只设 1，不打满、不触发 429。
 */

const POLICY_PATH = (name: string) => `/api/v1/mcp/tools/${encodeURIComponent(name)}/policy`
const SETTINGS_PATH = '/api/v1/settings'
const DATASOURCES_PATH = '/api/v1/datasources'

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

function auth(token: string) {
  return { Authorization: 'Bearer ' + token }
}

/** 等 PUT 响应用：避免把长内联条件写进 waitForResponse（可读性与格式都更稳）。 */
function isPutTo(res: Response, path: string) {
  return res.url().includes(path) && res.request().method() === 'PUT'
}

interface PolicyBody {
  name: string
  enabled: boolean
  max_rows: number | null
  daily_quota: number | null
  confirm_required: boolean
}

async function readPolicy(request: APIRequestContext, token: string, name: string) {
  const path = POLICY_PATH(name)
  const res = await request.get(path, { headers: auth(token), failOnStatusCode: false })
  expect(res.status(), `GET ${path} 应为 200`).toBe(200)
  const body = (await res.json()) as { data: PolicyBody }
  return body.data
}

/** 造一个 e2e 专用数据源：策略按 datasource_id 存，互不影响其它用例。 */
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
  const path = `${DATASOURCES_PATH}/${id}`
  await request.delete(path, { headers: auth(token), failOnStatusCode: false })
}

/** 在工具策略页选中指定数据源（下拉选项文案形如 `名称 (id)`）。 */
async function pickDatasource(page: Page, id: string) {
  await page.getByTestId('policy-datasource').click()
  const option = page.locator('.ant-select-item-option').filter({ hasText: id }).first()
  await expect(option).toBeVisible({ timeout: 10_000 })
  await option.click()
}

test('工具策略：daily_quota 填 0 被拦截，填 1 保存后回读一致', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 登录令牌').toBeTruthy()
  const dsId = uniqueId('e2e-quota')
  const toolName = `${dsId}_list_tables`
  await createDatasource(request, token!, dsId)

  try {
    // 未配置 ⇒ null（不限额）
    expect((await readPolicy(request, token!, toolName)).daily_quota).toBeNull()

    await uiLogin(page)
    await page.goto('/tool-policies')
    await pickDatasource(page, dsId)

    // ant-design-vue 的 InputNumber 把 `data-testid` 透传到内部 `<input>`（inheritAttrs:
    // false + attrs 合并进 VcInputNumber），所以这里直接拿 testid 元素，不能再 `.locator('input')`
    // ——首跑就是这样取不到的（PR #84 e2e-ci：element(s) not found）。
    const quotaInput = page.getByTestId('policy-daily-quota-list_tables')
    const saveButton = page.getByTestId('policy-save-list_tables')
    await expect(quotaInput).toBeVisible({ timeout: 15_000 })

    // --- 0 是非法值：前端拦截并提示，且不落库 -------------------------------
    await quotaInput.fill('0')
    await saveButton.click()
    await expect(page.getByText('每日配额必须大于 0', { exact: false })).toBeVisible()
    expect((await readPolicy(request, token!, toolName)).daily_quota, '0 不应被保存').toBeNull()

    // --- 正数：保存 → 接口回读 → 刷新后 UI 回读 ----------------------------
    await quotaInput.fill('1')
    const [putResponse] = await Promise.all([
      page.waitForResponse((r) => isPutTo(r, POLICY_PATH(toolName))),
      saveButton.click(),
    ])
    expect(putResponse.status(), 'PUT policy 应为 200').toBe(200)
    const saved = (await putResponse.json()) as { data: PolicyBody }
    expect(saved.data.daily_quota).toBe(1)
    expect((await readPolicy(request, token!, toolName)).daily_quota).toBe(1)

    await page.reload()
    await pickDatasource(page, dsId)
    const reloaded = page.getByTestId('policy-daily-quota-list_tables')
    await expect(reloaded).toHaveValue('1')
  } finally {
    // 策略随数据源级联删除（progress.md §7 #8），无需单独复位
    await removeDatasource(request, token!, dsId)
  }
})

test('设置页：per_datasource_qps 可填 0（关闭按数据源限流）并回读为 0', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 登录令牌').toBeTruthy()

  const before = await request.get(SETTINGS_PATH, { headers: auth(token!), failOnStatusCode: false })
  expect(before.status(), 'GET /api/v1/settings 应为 200').toBe(200)
  const snapshot = (await before.json()) as { data: Record<string, unknown> }
  const original = snapshot.data['rate_limit.per_datasource_qps'] ?? 20

  try {
    await uiLogin(page)
    // 并行下 GET /settings 可能晚于输入：先等首屏设置加载完再填，避免异步回填把 0 覆盖回旧值。
    const settingsLoaded = page
      .waitForResponse((r) => r.request().method() === 'GET' && r.url().includes(SETTINGS_PATH))
      .catch(() => null)
    await page.goto('/settings')
    await settingsLoaded
    await page.getByRole('tab', { name: '限流' }).click()

    const input = page.getByTestId('settings-per-ds-qps')
    await expect(input).toBeVisible({ timeout: 15_000 })
    await input.fill('0')

    const [putResponse] = await Promise.all([
      page.waitForResponse((r) => isPutTo(r, SETTINGS_PATH)),
      page.getByTestId('settings-save-rate-limit').click(),
    ])
    expect(putResponse.status(), 'PUT /api/v1/settings 应为 200').toBe(200)
    const saved = (await putResponse.json()) as { data: Record<string, unknown> }
    expect(saved.data['rate_limit.per_datasource_qps']).toBe(0)

    const after = await request.get(SETTINGS_PATH, { headers: auth(token!), failOnStatusCode: false })
    expect(after.status(), 'GET /api/v1/settings 应为 200').toBe(200)
    const body = (await after.json()) as { data: Record<string, unknown> }
    expect(body.data['rate_limit.per_datasource_qps']).toBe(0)

    // 刷新后 UI 仍读回 0（不是只在前端内存里生效）
    await page.reload()
    await page.getByRole('tab', { name: '限流' }).click()
    await expect(page.getByTestId('settings-per-ds-qps')).toHaveValue('0')
  } finally {
    await request.put(SETTINGS_PATH, {
      headers: auth(token!),
      data: { 'rate_limit.per_datasource_qps': original },
      failOnStatusCode: false,
    })
  }
})
