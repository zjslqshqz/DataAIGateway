import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/** 工具调用（optimization-plan §4.2-3）：选工具 → 调用 → 结果渲染 → 审计出现记录。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('选择工具 → 调用 → 结果渲染 → 审计出现记录', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/mcp-tools')

  const tools = page.getByTestId('mcp-tool')
  await page.waitForTimeout(500)
  test.skip((await tools.count()) === 0, '没有可用工具（需先注册数据源）')

  // 优先选无需参数的 list_schemas，避免必填参数导致调用失败
  const noArg = tools.filter({ hasText: 'list_schemas' })
  if ((await noArg.count()) > 0) await noArg.first().click()
  else await tools.first().click()

  await page.getByTestId('mcp-invoke').click()
  await expect(page.getByTestId('mcp-result')).toBeVisible({ timeout: 15_000 })

  await page.goto('/audit')
  // 审计表开启了横向滚动（AppListPage scroll-x），antd 会插入一行隐藏的
  // `ant-table-measure-row` 作为首个 tr，需排除掉再断言数据行。
  await expect(page.locator('tbody tr:not(.ant-table-measure-row)').first()).toBeVisible({
    timeout: 15_000,
  })
})
