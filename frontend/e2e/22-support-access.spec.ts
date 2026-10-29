import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * 支持访问（§30）：限时只读跨租户窗口。
 *
 * 断言链路：平台页开窗 → 横幅出现 → 带会话的读取切到目标租户 → 写被 403 拒绝 →
 * 结束 → 横幅消失。租户由用例自建，finally 删除。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('支持访问：开窗 → 只读切租户 → 写被拒 → 结束', async ({ page, request }) => {
  await uiLogin(page)
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const tenant = uniqueId('e2e-support')
  const created = await request.post('/api/v1/tenants', {
    headers: { authorization: `Bearer ${token}` },
    data: { id: tenant, name: tenant },
  })
  expect(created.ok(), '租户创建必须成功').toBeTruthy()

  try {
    await page.goto('/platform')
    const row = page.locator('tr', { hasText: tenant }).first()
    await expect(row).toBeVisible({ timeout: 15_000 })

    await row.getByTestId('platform-support').click()
    await page.getByTestId('support-reason').fill('e2e 支持访问验证')
    await page.locator('.ant-modal-footer .ant-btn-primary').click()

    // 横幅出现，且剩余时间在走
    const banner = page.getByTestId('support-banner')
    await expect(banner).toBeVisible({ timeout: 15_000 })
    await expect(banner).toContainText(tenant)
    await expect(page.getByTestId('support-remaining')).toContainText('剩余')

    // 服务端：会话 id 可从列表拿到
    const sessions = await request.get('/api/v1/platform/support-sessions', {
      headers: { authorization: `Bearer ${token}` },
    })
    expect(sessions.ok()).toBeTruthy()
    const body = (await sessions.json()) as { data?: { id: string; target_tenant: string }[] }
    const session = body.data?.find((item) => item.target_tenant === tenant)
    expect(session, '刚开的窗口必须出现在列表里').toBeTruthy()

    // 读：带会话时看到的是目标租户（空列表），不带时看不到该租户的任何数据源
    const scoped = await request.get('/api/v1/datasources?page_size=100', {
      headers: { authorization: `Bearer ${token}`, 'x-support-session': session!.id },
    })
    expect(scoped.ok()).toBeTruthy()
    const scopedBody = (await scoped.json()) as { data?: { total?: number } }
    expect(scopedBody.data?.total, '目标租户没有数据源').toBe(0)

    // 写：同一会话下必须 403（只读门）
    const denied = await request.post('/api/v1/datasources', {
      headers: { authorization: `Bearer ${token}`, 'x-support-session': session!.id },
      data: {
        id: 'should-not-exist',
        name: 'x',
        db_type: 'sqlite',
        credential_ref: { type: 'env', var: 'X' },
      },
      failOnStatusCode: false,
    })
    expect(denied.status(), '支持访问只读').toBe(403)

    // 结束：横幅消失
    await page.getByTestId('support-end').click()
    await expect(banner).toHaveCount(0, { timeout: 15_000 })
  } finally {
    await request.delete(`/api/v1/tenants/${tenant}`, {
      headers: { authorization: `Bearer ${token}` },
      failOnStatusCode: false,
    })
  }
})
