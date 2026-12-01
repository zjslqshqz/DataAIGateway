import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * Issue #359 / 计划 §3：AI 会话工作台（P1：会话 CRUD 与上下文）。
 * 消息流式依赖外部模型；本 spec 只覆盖会话列表/新建/删除（后端 SSE 由真库用例覆盖）。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
  const token = await apiLogin(request)
  test.skip(!token, 'admin login failed')
  const res = await request.get('/api/v1/ai/sessions', {
    headers: { authorization: `Bearer ${token}` },
  })
  test.skip(res.status() === 404, 'AI sessions disabled in this environment')
})

test('AI 会话：新建 → 选中 → 删除', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/ai')

  const title = uniqueId('e2e-ai')
  await page.getByTestId('ai-new-session').click()
  await page.getByTestId('ai-new-title').fill(title)
  await page.locator('.ant-modal-footer .ant-btn-primary').click()

  const list = page.getByTestId('ai-session-list')
  await expect(list.getByText(title)).toBeVisible({ timeout: 10_000 })
  await list.getByText(title).click()
  await expect(page.getByTestId('ai-messages')).toBeVisible()
  await expect(page.getByTestId('ai-input')).toBeVisible()

  const row = list.getByText(title).locator('xpath=ancestor::li')
  await row.getByTestId('ai-session-delete').click()
  await page.locator('.ant-popconfirm .ant-btn-primary').click()
  await expect(list.getByText(title)).toHaveCount(0, { timeout: 10_000 })
})

test('AI 提示词模板：新建 → 列表可见 → 删除', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/ai')

  await page.getByTestId('ai-manage-templates').click()
  await page.getByTestId('ai-template-new').click()
  const name = uniqueId('e2e-tpl')
  await page.getByTestId('ai-template-name').fill(name)
  await page.getByTestId('ai-template-prompt').fill('be concise')
  await page.locator('.ant-modal-footer .ant-btn-primary').click()

  const list = page.getByTestId('ai-template-list')
  await expect(list.getByText(name)).toBeVisible({ timeout: 10_000 })

  const row = list.getByText(name).locator('xpath=ancestor::li')
  await row.getByRole('button', { name: /删\s*除/ }).click()
  await page.locator('.ant-popconfirm .ant-btn-primary').click()
  await expect(list.getByText(name)).toHaveCount(0, { timeout: 10_000 })
})
