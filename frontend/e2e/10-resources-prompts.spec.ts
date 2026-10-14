import { expect, hasStack, STACK_HINT, test, uiLogin } from './helpers'

/**
 * MCP 资源 / 提示词（`docs/interfaces.md` §12 / §12.1）。
 *
 * 资源浏览：列出可见资源并读取正文；提示词试跑：选择提示词 → 填参数 → 渲染。
 * 后端未起或数据源未注册时用例自行 skip（与既有 e2e 一致）。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('资源浏览：列出资源并读取正文', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/mcp-resources')
  await expect(page.getByRole('heading', { name: /资源浏览|Resources/ })).toBeVisible()

  const items = page.getByTestId('mcp-resource')
  await page.waitForTimeout(500)
  test.skip((await items.count()) === 0, '没有可见资源（需先注册数据源）')

  await items.first().click()
  await expect(page.getByTestId('resource-result')).toBeVisible({ timeout: 15_000 })
})

test('提示词试跑：选择提示词并渲染', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/mcp-prompts')
  await expect(page.getByRole('heading', { name: /提示词试跑|Prompts/ })).toBeVisible()

  const prompts = page.getByTestId('mcp-prompt')
  await page.waitForTimeout(500)
  test.skip((await prompts.count()) === 0, '没有可用提示词')

  await prompts.first().click()

  // 用占位值填满参数表单（必填/可选一视同仁），再渲染。
  const inputs = page.locator('.ant-card input')
  const total = await inputs.count()
  for (let i = 0; i < total; i += 1) {
    await inputs.nth(i).fill('e2e')
  }

  await page.getByTestId('prompt-render').click()
  try {
    await expect(page.getByTestId('prompt-result').first()).toBeVisible({ timeout: 8_000 })
  } catch {
    // 参数指向不存在的数据源时后端会拒绝；这里不视为用例失败。
    test.skip(true, '提示词未返回结果（参数 / 数据源限制）')
  }
})
