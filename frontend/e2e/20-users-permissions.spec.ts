import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { Page } from '@playwright/test'

/**
 * 用户页补齐的两项后端能力（A3 §23.3 / E2 §27）：权限试算抽屉 + 吊销会话。
 *
 * 用**自建用户**做操作对象：吊销真实账号会把当前会话踢掉，权限试算也要求对象
 * 可预测。用例在 finally 里删掉自建用户，避免把 dev 库撑大。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

async function createViewer(page: Page, username: string) {
  await page.goto('/users')
  await page.getByTestId('user-create').click()
  await page.getByTestId('user-username').fill(username)
  await page.getByTestId('user-password').fill('e2e-pass-123')
  // 新建表单默认 role=viewer，无需改下拉（避免依赖选项文案）。
  // antd 会在两个汉字间插空格（"保 存"），故用 \s* 匹配（同 18-privileged-write）。
  await page.getByRole('button', { name: /保\s*存/ }).click()
  await expect(page.getByRole('cell', { name: username, exact: true })).toBeVisible({
    timeout: 15_000,
  })
}

async function userIdByUsername(page: Page, token: string, username: string) {
  const res = await page.request.get('/api/v1/users?page_size=100', {
    headers: { authorization: `Bearer ${token}` },
  })
  const body = (await res.json()) as { data?: { items?: { id: string; username: string }[] } }
  return body.data?.items?.find((item) => item.username === username)?.id
}

test('权限试算展示生效操作；吊销会话后该用户令牌立即失效', async ({ page, request }) => {
  const username = uniqueId('e2e-perm')
  await uiLogin(page)
  await createViewer(page, username)

  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const userId = await userIdByUsername(page, token!, username)
  expect(userId, '刚刚创建的用户必须出现在列表里').toBeTruthy()

  try {
    // §27：viewer 的生效操作含 datasource:read / tool:call，不含 user:manage
    const row = page.locator('tr', { hasText: username }).first()
    await row.getByTestId('user-permissions').click()
    await expect(page.getByTestId('perm-operations')).toContainText('datasource:read')
    await expect(page.getByTestId('perm-operations')).toContainText('tool:call')
    await expect(page.getByTestId('perm-operations')).not.toContainText('user:manage')
    await page.keyboard.press('Escape')

    // §23.3：吊销 → 该用户已签发令牌的下一个请求即 401
    const userToken = await apiLogin(request, username, 'e2e-pass-123')
    expect(userToken, '自建用户必须能登录').toBeTruthy()

    await row.getByTestId('user-revoke').click()
    await page.getByRole('button', { name: /确\s*定/ }).click()
    await expect(page.getByText('已吊销', { exact: false })).toBeVisible()

    const info = await request.get('/api/v1/auth/userinfo', {
      headers: { authorization: `Bearer ${userToken}` },
    })
    expect(info.status(), '吊销后旧令牌必须 401').toBe(401)
  } finally {
    if (userId) {
      await page.request.delete(`/api/v1/users/${userId}`, {
        headers: { authorization: `Bearer ${token}` },
      })
    }
  }
})
