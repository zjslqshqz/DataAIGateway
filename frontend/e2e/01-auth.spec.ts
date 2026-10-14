import { expect, hasStack, STACK_HINT, test, uiLogin, TEST_USER } from './helpers'

// 纯前端用例（不需要后端）
test('未登录访问受保护路由 → 重定向到 /login', async ({ page }) => {
  await page.goto('/datasource')
  await expect(page).toHaveURL(/\/login/)
})

test('登录页渲染用户名 / 密码 / 提交按钮', async ({ page }) => {
  await page.goto('/login')
  await expect(page.getByTestId('login-username')).toBeVisible()
  await expect(page.getByTestId('login-password')).toBeVisible()
  await expect(page.getByTestId('login-submit')).toBeVisible()
})

// 需要后端（3000）
test('登录成功 → 进入仪表盘，顶部出现用户名', async ({ page, request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
  await uiLogin(page)
  await expect(page).toHaveURL(/\/dashboard/)
  await expect(page.getByText(TEST_USER, { exact: false }).first()).toBeVisible()
})

test('登出 → 回到 /login，再访问受保护路由仍被拦截', async ({ page, request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
  await uiLogin(page)
  await page.locator('.header .user').click()
  await page.getByText('退出登录').click()
  await expect(page).toHaveURL(/\/login/)

  await page.goto('/datasource')
  await expect(page).toHaveURL(/\/login/)
})
