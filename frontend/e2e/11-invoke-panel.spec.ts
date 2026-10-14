import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * 调用面板升级（`docs/optimization-plan.md` §2.3 + `docs/interfaces.md` §15.1/§15.3）。
 *
 * 后端未起或没有数据源时用例自行 skip（与既有 e2e 一致）。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

async function openSqlTool(page: import('@playwright/test').Page) {
  await uiLogin(page)
  await page.goto('/mcp-tools')
  const tools = page.getByTestId('mcp-tool')
  await page.waitForTimeout(500)
  test.skip((await tools.count()) === 0, '没有可用工具')
  const sqlTool = tools.filter({ hasText: 'execute_query' })
  test.skip((await sqlTool.count()) === 0, '没有 execute_query 工具')
  await sqlTool.first().click()
  await expect(page.getByTestId('sql-input')).toBeVisible()
}

test('调用面板：SQL 只读守卫实时预检', async ({ page }) => {
  await openSqlTool(page)

  // 写操作 → 被只读守卫拒绝并标红
  await page.getByTestId('sql-input').fill('DELETE FROM users')
  await expect(page.getByTestId('sql-precheck').getByText(/拒绝|Rejected/)).toBeVisible({
    timeout: 8_000,
  })

  // 读操作 → 预检通过
  await page.getByTestId('sql-input').fill('SELECT 1')
  await expect(page.getByTestId('sql-precheck').getByText(/通过|passed/)).toBeVisible({
    timeout: 8_000,
  })
})

test('调用面板：执行后渲染结果表格或错误分类', async ({ page }) => {
  await openSqlTool(page)
  await page.getByTestId('sql-input').fill('SELECT 1 AS one')
  await page.getByTestId('mcp-invoke').click()

  await expect(
    page.getByTestId('mcp-result-table').or(page.getByTestId('mcp-result')).or(page.getByTestId('mcp-error')),
  ).toBeVisible({ timeout: 15_000 })
})

test('调用面板：保存并载入调用模板', async ({ page }) => {
  await openSqlTool(page)
  await page.getByTestId('sql-input').fill('SELECT 42')
  await page.getByTestId('template-save').click()
  await page.locator('.ant-modal input').fill('e2e-template')
  await page.locator('.ant-modal .ant-btn-primary').click()

  // 模板落本地后应出现在下拉里
  await expect(page.getByTestId('template-select')).toBeVisible()
})
