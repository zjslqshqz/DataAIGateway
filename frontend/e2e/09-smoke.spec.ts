import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/** 页面冒烟：仪表盘 / 审计 / 设置 渲染无崩溃（optimization-plan §4.2）。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

for (const path of ['/dashboard', '/audit', '/settings']) {
  test(`冒烟：${path} 正常渲染`, async ({ page }) => {
    await uiLogin(page)
    await page.goto(path)
    await expect(page.locator('.page-container').first()).toBeVisible({ timeout: 15_000 })
    await expect(page.locator('text=/Uncaught|TypeError|Cannot read/')).toHaveCount(0)
  })
}
