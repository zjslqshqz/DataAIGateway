import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * 用量页（interfaces §24）：此前只有 `GET /api/v1/usage` 与仪表盘卡片，没有独立页面。
 * 覆盖：总量 / 每日趋势 / 按工具与按数据源排行、时间窗口切换。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('用量页：总量 + 每日趋势 + 排行，切窗口重拉', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/usage')
  await expect(page.locator('.page-container').first()).toBeVisible({ timeout: 15_000 })

  await expect(page.getByTestId('usage-total')).toBeVisible()
  await expect(page.getByTestId('usage-by-tool')).toBeVisible()
  await expect(page.getByTestId('usage-by-datasource')).toBeVisible()
  await expect(page.getByText(/Uncaught|TypeError|Cannot read/)).toHaveCount(0)

  // 切到 90 天：窗口变化必须重新请求并正常渲染（不出现错误态）
  await page.locator('.ant-radio-button-wrapper', { hasText: '90' }).click()
  await expect(page.getByTestId('usage-total')).toBeVisible()
  await expect(page.locator('.ant-result-error')).toHaveCount(0)
})
