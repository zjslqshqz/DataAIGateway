import { expect, hasStack, STACK_HINT, test, uiLogin, VIEWER_PASSWORD, VIEWER_USER } from './helpers'

/** 权限（optimization-plan §4.2-5）：viewer 无「新增数据源」入口，看不到审计页。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
  test.skip(!VIEWER_USER || !VIEWER_PASSWORD, '未提供 E2E_VIEWER_USER / E2E_VIEWER_PASSWORD')
})

test('viewer 登录 → 无新增入口、访问审计被拦到 /403', async ({ page }) => {
  await uiLogin(page, VIEWER_USER!, VIEWER_PASSWORD!)

  await page.goto('/datasource')
  await expect(page.getByTestId('ds-create')).toHaveCount(0)

  await page.goto('/audit')
  await expect(page).toHaveURL(/\/403/)
})
