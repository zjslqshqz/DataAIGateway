import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * 调试联调（`docs/optimization-plan.md` §2.6 + `docs/interfaces.md` §15.3）。
 *
 * 客户端配置片段是纯前端生成；登录需要后端，故整体按既有 e2e 约定 skip。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('调试联调：配置片段 + 协议版本提示', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/mcp-debug')
  await expect(page.getByRole('heading', { name: /调试联调|Debug/ })).toBeVisible()

  // 协议版本约束与 Mcp-Name 提示必须出现（§15.3 / D4）
  await expect(page.getByTestId('debug-proto-warning')).toContainText('2026-07-28')
  await expect(page.getByTestId('debug-proto-warning')).toContainText(/Mcp-Name/)

  const snippet = page.getByTestId('debug-snippet')
  await expect(snippet).toContainText('mcpServers')
  await expect(snippet).toContainText('/mcp')

  // 切到 stdio 变体：antd 的 radio-button 原生 input 被 CSS 置为 width/height:0 且
  // pointer-events:none（见 ant-design-vue radio/style），不可点击，需点击可见的 wrapper。
  await page.locator('.ant-radio-button-wrapper', { hasText: 'stdio' }).click()
  await expect(snippet).toContainText('command')
})
