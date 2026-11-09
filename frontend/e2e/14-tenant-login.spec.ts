import { apiLogin, expect, hasStack, STACK_HINT, test, TEST_PASSWORD, TEST_USER, uniqueId } from './helpers'
import type { APIRequestContext, Page } from '@playwright/test'

/**
 * 多租户登录（BE1，契约 `docs/interfaces.md §4 / §4.1`，2026-10-17 冻结）。
 *
 * 覆盖：
 * - `tenant` 省略 / 空串 / 显式 `default` 三者等价，响应 `tenant_id` 为 default 租户；
 * - 统一失败语义：未知租户、词法非法的租户、跨租户同名账号，返回的 401 **与口令错误完全相同**
 *   （不得成为租户存在性探针）；
 * - UI：登录页租户输入框（可省略）、显式租户登录成功、未知租户登录失败时停留 /login 且不落 token。
 *
 * 前置：后端须为含多租户登录的构建（`feat/m6-multitenant-login`，BE1）；旧二进制缺
 * `tenant` 字段时「显式租户」相关断言会失败，这是口径差异，不是环境噪声。
 *
 * 限速：`POST /auth/login` 按 `(客户端 IP, username)` 计 10 次/60s（§4.1）。本文件对
 * `admin` 的**失败**尝试最多 5 次（成功登录会重置计数），其余负向用例一律用一次性用户名，
 * 以免并行执行时把共享限速桶打满、把其它用例误伤成 429。
 */

const DEFAULT_TENANT = process.env.E2E_DEFAULT_TENANT ?? 'default'
const TENANT2 = process.env.E2E_TENANT2
const TENANT2_USER = process.env.E2E_TENANT2_USER
const TENANT2_PASSWORD = process.env.E2E_TENANT2_PASSWORD

const LOGIN_PATH = '/api/v1/auth/login'

interface LoginEnvelope {
  code: number
  data: { token: string; role: string; tenant_id: string; expires_at: number } | null
  message: string
}

/** 原样发一次登录请求，保留状态码与完整 envelope（不做 `data` 解包）。 */
async function rawLogin(
  request: APIRequestContext,
  body: Record<string, unknown>,
): Promise<{ status: number; body: LoginEnvelope }> {
  const res = await request.post(LOGIN_PATH, { data: body, failOnStatusCode: false })
  return { status: res.status(), body: (await res.json()) as LoginEnvelope }
}

/** 建一个空租户（平台级资源，仅 default 租户 admin 可建，§5.4）。 */
async function createTenant(request: APIRequestContext, id: string): Promise<boolean> {
  const token = await apiLogin(request)
  if (!token) return false
  const res = await request.post('/api/v1/tenants', {
    data: { id, name: `e2e 登录租户 ${id}` },
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
  return res.ok()
}

async function deleteTenant(request: APIRequestContext, id: string): Promise<void> {
  const token = await apiLogin(request)
  if (!token) return
  await request.delete(`/api/v1/tenants/${encodeURIComponent(id)}`, {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
}

/** 在登录页填表并提交（不等待跳转）；`tenant === undefined` 时租户输入框留空。 */
async function submitLogin(page: Page, user: string, password: string, tenant?: string): Promise<void> {
  await page.goto('/login')
  await page.getByTestId('login-username').fill(user)
  await page.getByTestId('login-password').fill(password)
  if (tenant !== undefined) await page.getByTestId('login-tenant').fill(tenant)
  await page.getByTestId('login-submit').click()
}

test.describe('多租户登录 · 接口契约', () => {
  test.beforeEach(async ({ request }) => {
    test.skip(!(await hasStack(request)), STACK_HINT)
  })

  test('省略 tenant 与显式 tenant=default 等价，响应带 default 租户', async ({ request }) => {
    const omitted = await rawLogin(request, { username: TEST_USER, password: TEST_PASSWORD })
    const explicit = await rawLogin(request, {
      username: TEST_USER,
      password: TEST_PASSWORD,
      tenant: DEFAULT_TENANT,
    })

    for (const res of [omitted, explicit]) {
      expect(res.status).toBe(200)
      expect(res.body.code).toBe(0)
      expect(res.body.data).not.toBeNull()
      expect(res.body.data?.token).toBeTruthy()
      expect(res.body.data?.tenant_id).toBe(DEFAULT_TENANT)
      // §4：expires_at 为 Unix 秒，且必须在未来
      expect(res.body.data?.expires_at).toBeGreaterThan(Math.floor(Date.now() / 1000))
    }
  })

  test('tenant 为空串 / 纯空白时按 default 处理（向后兼容）', async ({ request }) => {
    for (const tenant of ['', '   ']) {
      const res = await rawLogin(request, {
        username: TEST_USER,
        password: TEST_PASSWORD,
        tenant,
      })
      expect(res.status, `tenant=${JSON.stringify(tenant)} 应回落 default`).toBe(200)
      expect(res.body.data?.tenant_id).toBe(DEFAULT_TENANT)
    }
  })

  test('未知租户 / 词法非法 / 跨租户同名账号 → 与口令错误完全相同的 401', async ({ request }) => {
    // 基准：口令错误（同账号，否则「租户不存在」与「口令错误」的差异会被漏掉）
    const wrongPassword = await rawLogin(request, {
      username: TEST_USER,
      password: `wrong-${uniqueId('pw')}`,
    })
    expect(wrongPassword.status).toBe(401)

    const unknownTenant = `no-such-${uniqueId('tenant')}`
    const tenantId = `e2e-login-${uniqueId('t')}`
    const created = await createTenant(request, tenantId)

    try {
      const cases: Array<{ label: string; body: Record<string, unknown> }> = [
        {
          label: '未知租户',
          body: { username: TEST_USER, password: TEST_PASSWORD, tenant: unknownTenant },
        },
        {
          label: '词法非法（含空格/斜杠）',
          body: { username: TEST_USER, password: TEST_PASSWORD, tenant: 'bad tenant/x' },
        },
        {
          label: '超长租户（>64）',
          body: { username: TEST_USER, password: TEST_PASSWORD, tenant: 'x'.repeat(65) },
        },
      ]
      if (created) {
        // 真实存在但用户不属于它：同名账号不得跨租户登录
        cases.push({
          label: '跨租户同名账号',
          body: { username: TEST_USER, password: TEST_PASSWORD, tenant: tenantId },
        })
      }

      for (const c of cases) {
        const res = await rawLogin(request, c.body)
        expect(res.status, `${c.label} 必须是 401（不是 400/404）`).toBe(401)
        expect(res.body.code, `${c.label} 的 code 必须与口令错误一致`).toBe(wrongPassword.body.code)
        // §45：失败 data 携带统一的 error 对象，内容必须与口令错误完全一致
        expect(res.body.data, `${c.label} 的 data.error 必须与口令错误一致`).toEqual(wrongPassword.body.data)
        // 统一失败语义：与口令错误逐字段相同，且不得回显请求里的租户 id（防探测）
        expect(res.body, `${c.label} 的响应体必须与口令错误完全相同`).toEqual(wrongPassword.body)
        const echoed = JSON.stringify(res.body)
        expect(echoed).not.toContain(unknownTenant)
        expect(echoed).not.toContain(tenantId)
      }
    } finally {
      if (created) await deleteTenant(request, tenantId)
    }
  })

  test('登录换到的 token 在 userinfo 里回显同一租户', async ({ request }) => {
    const res = await rawLogin(request, {
      username: TEST_USER,
      password: TEST_PASSWORD,
      tenant: DEFAULT_TENANT,
    })
    expect(res.status).toBe(200)
    const token = res.body.data?.token ?? ''

    const userinfo = await request.get('/api/v1/auth/userinfo', {
      headers: { Authorization: `Bearer ${token}` },
      failOnStatusCode: false,
    })
    expect(userinfo.status()).toBe(200)
    const body = (await userinfo.json()) as { data?: { username: string; tenant_id: string } }
    expect(body.data?.username).toBe(TEST_USER)
    expect(body.data?.tenant_id).toBe(DEFAULT_TENANT)
  })
})

test.describe('多租户登录 · 登录页', () => {
  test('登录页渲染可选「租户」输入框（无需后端）', async ({ page }) => {
    await page.goto('/login')
    await expect(page.getByTestId('login-tenant')).toBeVisible()
    // 可选字段：不填也能提交
    await expect(page.getByTestId('login-submit')).toBeEnabled()
  })

  test('显式 tenant=default 登录 → 进入仪表盘，会话租户为 default', async ({ page, request }) => {
    test.skip(!(await hasStack(request)), STACK_HINT)

    await submitLogin(page, TEST_USER, TEST_PASSWORD, DEFAULT_TENANT)
    await expect(page).toHaveURL(/\/dashboard/)

    const stored = await page.evaluate(() => localStorage.getItem('platform_user'))
    expect(stored).toBeTruthy()
    expect((JSON.parse(stored ?? '{}') as { tenant_id?: string }).tenant_id).toBe(DEFAULT_TENANT)
  })

  test('未知租户登录 → 停留 /login、提示错误、不落 token', async ({ page, request }) => {
    test.skip(!(await hasStack(request)), STACK_HINT)

    // 一次性用户名：既符合「用户不存在」，也不占用 admin 的限速桶（§4.1）
    const user = uniqueId('e2e-ghost')
    await submitLogin(page, user, TEST_PASSWORD, `no-such-${uniqueId('tenant')}`)

    await expect(page).toHaveURL(/\/login/)
    await expect(page.locator('.ant-message-notice-content')).toBeVisible()
    const token = await page.evaluate(() => localStorage.getItem('platform_token'))
    expect(token).toBeNull()
  })

  test('第二租户真实账号登录（需 E2E_TENANT2 / E2E_TENANT2_USER / E2E_TENANT2_PASSWORD）', async ({
    page,
    request,
  }) => {
    test.skip(
      !TENANT2 || !TENANT2_USER || !TENANT2_PASSWORD,
      '未提供第二租户账号（E2E_TENANT2*），跳过真实跨租户登录',
    )
    test.skip(!(await hasStack(request)), STACK_HINT)

    await submitLogin(page, TENANT2_USER!, TENANT2_PASSWORD!, TENANT2)
    await expect(page).toHaveURL(/\/dashboard/)

    const stored = await page.evaluate(() => localStorage.getItem('platform_user'))
    expect((JSON.parse(stored ?? '{}') as { tenant_id?: string }).tenant_id).toBe(TENANT2)
  })
})
