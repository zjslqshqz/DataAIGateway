import { expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * 「测试连接」展示真实失败原因（PR#10 回归 / optimization-plan §1.3）。
 * 关键点：未保存即可用「当前表单明文」测试；失败返回 200 + HealthReport，
 * 前端展示原因，而不是「请先保存」。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('未保存数据源：测试成功展示数据库版本', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()

  await page.getByTestId('ds-id').fill(uniqueId('e2e-testconn-ok'))
  await page.getByTestId('ds-name').fill('e2e test-connection ok')
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')

  await page.getByTestId('ds-test').click()

  const msg = page.locator('.ant-message')
  await expect(msg).toBeVisible({ timeout: 15_000 })
  // §48：e2e 栈固定 PG16，成功提示带上探测到的服务端版本
  await expect(msg).toContainText('连接成功（16.')
})

test('未保存数据源：测试连接用当前表单，失败时展示原因', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()

  await page.getByTestId('ds-id').fill(uniqueId('e2e-testconn'))
  await page.getByTestId('ds-name').fill('e2e test-connection')
  // 故意填不可达的端口，确保失败
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('1')
  await page.getByTestId('ds-database').fill('nope')
  await page.getByTestId('ds-username').fill('nobody')
  await page.getByTestId('ds-password').fill('wrong-password')

  await page.getByTestId('ds-test').click()

  const msg = page.locator('.ant-message')
  await expect(msg).toBeVisible({ timeout: 15_000 })
  // 展示的是「连接失败原因」，不是要求先保存
  await expect(msg).not.toContainText('先保存')
  await expect(msg.getByText(/失败|无法|连接|refused|timed out|error/i)).toBeVisible()
})
