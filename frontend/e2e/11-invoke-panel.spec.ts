import { expect, fillSqlEditor, findToolName, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * 调用面板升级（`docs/optimization-plan.md` §2.3 + `docs/interfaces.md` §15.1/§15.3）。
 *
 * 后端未起或没有数据源时用例自行 skip（与既有 e2e 一致）。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

async function openSqlTool(
  page: import('@playwright/test').Page,
  request: import('@playwright/test').APIRequestContext,
) {
  const name = await findToolName(request, 'execute_query')
  test.skip(!name, '没有 execute_query 工具')
  await uiLogin(page)
  await page.goto(`/mcp-tools?tool=${encodeURIComponent(name!)}`)
  await expect(page.getByTestId('sql-editor')).toBeVisible()
}

test('调用面板：SQL 只读守卫实时预检', async ({ page, request }) => {
  await openSqlTool(page, request)

  // 写操作 → 被只读守卫拒绝并标红
  await fillSqlEditor(page, 'DELETE FROM users')
  await expect(page.getByTestId('sql-precheck').getByText(/拒绝|Rejected/)).toBeVisible({
    timeout: 8_000,
  })
  // 预检拒绝同时映射为编辑器行内诊断（§52/P2）。
  await expect(page.locator('.cm-lintRange-error')).toBeVisible()

  // 读操作 → 预检通过
  await fillSqlEditor(page, 'SELECT 1')
  await expect(page.getByTestId('sql-precheck').getByText(/通过|passed/)).toBeVisible({
    timeout: 8_000,
  })
})

test('调用面板：执行后渲染结果表格或错误分类', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, 'SELECT 1 AS one')
  await page.getByTestId('mcp-invoke').click()

  await expect(
    page.getByTestId('mcp-result-table').or(page.getByTestId('mcp-result')).or(page.getByTestId('mcp-error')),
  ).toBeVisible({ timeout: 15_000 })
})

test('调用面板：保存并载入调用模板', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, 'SELECT 42')
  await page.getByTestId('template-save').click()
  await page.locator('.ant-modal input').fill('e2e-template')
  await page.locator('.ant-modal .ant-btn-primary').click()

  // 模板落本地后应出现在下拉里
  await expect(page.getByTestId('template-select')).toBeVisible()
})

test('调用面板：SQL 编辑器关键字补全可用', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, '')
  await page.keyboard.type('SEL')
  const tooltip = page.locator('.cm-tooltip-autocomplete')
  await expect(tooltip).toBeVisible({ timeout: 5_000 })
  await expect(tooltip).toContainText('SELECT')
})

test('调用面板：执行当前语句', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, 'SELECT 1 AS one')
  await page.getByTestId('mcp-run-current').click()
  await expect(
    page.getByTestId('mcp-result-table').or(page.getByTestId('mcp-result')).or(page.getByTestId('mcp-error')),
  ).toBeVisible({ timeout: 15_000 })
})

test('调用面板：SQL 格式化', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, 'select 1 as one')
  await page.getByTestId('sql-format').click()
  await expect(page.locator('.cm-content')).toContainText('SELECT')
  await expect(page.locator('.cm-content')).toContainText('AS')
})

test('调用面板：SQL 执行历史可复用', async ({ page, request }) => {
  await openSqlTool(page, request)
  await fillSqlEditor(page, 'SELECT 7 AS seven')
  await page.getByTestId('mcp-invoke').click()
  await expect(page.getByTestId('mcp-result-table').or(page.getByTestId('mcp-result'))).toBeVisible({
    timeout: 15_000,
  })

  const item = page.getByTestId('sql-history-item').first()
  await expect(item).toBeVisible()
  await expect(item).toContainText('SELECT 7 AS seven')

  await fillSqlEditor(page, 'SELECT 1')
  await item.getByTestId('sql-history-reuse').click()
  await expect(page.locator('.cm-content')).toContainText('SELECT 7 AS seven')
})

test('调用面板：多标签草稿切换与持久化', async ({ page, request }) => {
  await openSqlTool(page, request)
  await expect(page.getByTestId('sql-tab')).toHaveCount(1)

  await fillSqlEditor(page, 'SELECT 1 AS one')
  await page.getByTestId('sql-tab-add').click()
  await expect(page.getByTestId('sql-tab')).toHaveCount(2)
  await fillSqlEditor(page, 'SELECT 2 AS two')

  await page.getByTestId('sql-tab').first().click()
  await expect(page.locator('.cm-content')).toContainText('SELECT 1 AS one')
  await page.getByTestId('sql-tab').nth(1).click()
  await expect(page.locator('.cm-content')).toContainText('SELECT 2 AS two')

  await page.reload()
  await expect(page.getByTestId('sql-editor')).toBeVisible()
  await expect(page.locator('.cm-content')).toContainText('SELECT 2 AS two')
})

test('调用面板：多标签重命名与拖拽排序', async ({ page, request }) => {
  await openSqlTool(page, request)
  await page.getByTestId('sql-tab-add').click()
  await expect(page.getByTestId('sql-tab')).toHaveCount(2)

  await page.getByTestId('sql-tab').first().dblclick()
  const input = page.getByTestId('sql-tab-rename-input')
  await expect(input).toBeVisible()
  await input.fill('Report')
  await input.press('Enter')
  await expect(page.getByTestId('sql-tab').first()).toHaveText('Report')

  const items = page.getByTestId('sql-tab-item')
  await items.nth(1).dragTo(items.first())
  await expect
    .poll(async () => (await page.getByTestId('sql-tab').allInnerTexts()).map((t) => t.trim()))
    .toEqual(['SQL 2', 'Report'])

  await page.reload()
  await expect(page.getByTestId('sql-editor')).toBeVisible()
  await expect
    .poll(async () => (await page.getByTestId('sql-tab').allInnerTexts()).map((t) => t.trim()))
    .toEqual(['SQL 2', 'Report'])
})
