import { expect, fillSqlEditor, findToolName, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/** 只读守卫（optimization-plan §4.2-4）：写操作被拒且界面明确提示。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('execute_query 输入 DROP TABLE → 被拒且提示明确', async ({ page, request }) => {
  const name = await findToolName(request, 'execute_query')
  test.skip(!name, '没有 execute_query 工具（需先注册数据源）')
  await uiLogin(page)
  await page.goto(`/mcp-tools?tool=${encodeURIComponent(name!)}`)

  await fillSqlEditor(page, 'DROP TABLE customers')

  await page.getByTestId('mcp-invoke').click()

  // 只读守卫拒绝：出现错误提示（ant message），且不渲染成功结果
  await expect(
    page.locator('.ant-message').getByText(/只读|拒绝|read|forbidden|不被允许|只读守卫/i),
  ).toBeVisible({
    timeout: 15_000,
  })
  await expect(page.getByTestId('mcp-result')).toBeHidden()
})
