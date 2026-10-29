import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * 平台概览（E2 切片 2，契约 §29）：管理面唯一的跨租户读取面。
 *
 * 覆盖「页面能到、数据来自真接口、窗口可切、读取被留痕且标记为读操作」四件事；
 * 权限边界（非 default 租户 403）由 `platform-admin/tests/platform_overview_http.rs`
 * 的真 PG 用例守，这里不伪造他租户登录态。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('平台概览按租户展示计数，切窗口重拉，读取记入变更审计', async ({ page, request }) => {
  await uiLogin(page)

  // 菜单入口（§29.1 命名空间）：中文菜单项由 i18n 渲染
  await page.getByRole('menuitem', { name: /平台概览/ }).click()
  await expect(page).toHaveURL(/\/platform/)

  // 至少能看到 default 租户这一行，且计数列已渲染
  await expect(page.getByTestId('platform-tenant').first()).toBeVisible({ timeout: 15_000 })
  await expect(page.getByTestId('platform-tenant').filter({ hasText: 'default' }).first()).toBeVisible()
  await expect(page.getByText('跨租户只读汇总')).toBeVisible()

  // 切到 90 天窗口后仍然正常渲染（会重新请求，顺带再留一条痕）
  await page.getByTestId('platform-days').click()
  await page.locator('.ant-select-item-option').filter({ hasText: '近 90 天' }).click()
  await expect(page.getByTestId('platform-tenant').first()).toBeVisible({ timeout: 15_000 })

  // 每次成功读取都会写一行 admin_changes（§29.4，reversible=false）
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const res = await request.get('/api/v1/admin-changes?action=platform.tenant_overview&page_size=5', {
    headers: { authorization: `Bearer ${token}` },
  })
  expect(res.ok(), 'admin-changes 列表必须可读').toBeTruthy()
  const body = (await res.json()) as {
    data?: { total?: number; items?: { action: string; reversible: boolean }[] }
  }
  expect(body.data?.total ?? 0).toBeGreaterThan(0)
  expect(body.data?.items?.[0]?.reversible, '读记录不可回滚').toBe(false)

  // 变更审计页把它标成「读操作」而不是「不可回滚」
  await page.goto('/admin-changes')
  const row = page.locator('tr', { hasText: 'platform.tenant_overview' }).first()
  await expect(row).toBeVisible({ timeout: 15_000 })
  await expect(row.getByText('读操作')).toBeVisible()
})
