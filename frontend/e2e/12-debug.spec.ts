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
  const warning = page.getByTestId('debug-proto-warning')
  await expect(warning).toContainText('2026-07-28')
  await expect(warning).toContainText(/Mcp-Name/)
  // f1 §3：三项要求必须写清，且不得再写「草稿协议」（§6.1 已订正）
  await expect(warning).toContainText('server/discover')
  await expect(warning).toContainText('_meta')
  await expect(warning).toContainText('clientCapabilities')
  await expect(warning).not.toContainText('草稿')

  // MCP 地址默认跟随当前页面 origin（含端口），不再写死 localhost:3001
  const origin = new URL(page.url()).origin
  const hostInput = page.getByTestId('debug-host')
  await expect(hostInput).toHaveValue(new URL(page.url()).host)

  const snippet = page.getByTestId('debug-snippet')
  await expect(snippet).toContainText('mcpServers')
  await expect(snippet).toContainText(`${origin}/mcp/`)

  // 切到 stdio 变体：antd 的 radio-button 原生 input 被 CSS 置为 width/height:0 且
  // pointer-events:none（见 ant-design-vue radio/style），不可点击，需点击可见的 wrapper。
  await page.locator('.ant-radio-button-wrapper', { hasText: 'stdio' }).click()
  await expect(snippet).toContainText('command')
  // f1：stdio 入口并未随发行版提供，片段不能暗示它存在
  await expect(snippet).toContainText('serve_stdio')

  // Agent Skill：卡片只放摘要，完整内容进弹窗（避免整页被长文本撑高）
  await expect(page.getByTestId('debug-skill-copy')).toBeVisible()

  // 下载为 SKILL.md：必须在打开弹窗前点，否则弹窗遮罩会拦截点击
  const downloadPromise = page.waitForEvent('download')
  await page.getByTestId('debug-skill-download').click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toBe('SKILL.md')

  await page.getByText(/查看完整 Skill|View full skill/).click()
  const skill = page.getByTestId('debug-skill-full')
  await expect(skill).toBeVisible()
  await expect(skill).toContainText('name: dataaigateway-mcp')
  await expect(skill).toContainText(/version: 1\.\d+\.\d+/)
  await expect(skill).toContainText('backend: "DataAIGateway >= 0.0.6"')
  await expect(skill).toContainText('gateway_status')
  await expect(skill).toContainText('search_schema_page')
  await expect(skill).toContainText(`${origin}/mcp/`)
  await expect(skill).toContainText('Authorization: Bearer')
  // 实测修正：工具名必须带数据源前缀；tools/call 也要 Mcp-Name；提示词必填 datasource_id
  await expect(skill).toContainText('orders_db_list_tables')
  await expect(skill).toContainText('Mcp-Name')
  await expect(skill).toContainText('tools/call')
  await expect(skill).toContainText('datasource_id')
  await page.keyboard.press('Escape')
})
