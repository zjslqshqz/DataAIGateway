import { expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * 数据源全流程（optimization-plan §4.2-1）：
 * 登录 → 新增数据源（账号密码）→ 保存 → 列表出现。
 * 覆盖 t23：凭证默认「账号 + 密码」。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

async function openCreateForm(page: import('@playwright/test').Page) {
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()
  await expect(page.getByTestId('ds-save')).toBeVisible()
}

test('新增数据源（账号 + 密码）→ 保存 → 列表出现', async ({ page }) => {
  const id = uniqueId('e2e-ds')
  await uiLogin(page)
  await openCreateForm(page)

  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')
  await page.getByTestId('ds-save').click()

  // 列表页出现该数据源
  await expect(page.getByText(id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })
})

test('编辑态：密码留空不报错（保留原密码语义）', async ({ page }) => {
  const id = uniqueId('e2e-edit')
  await uiLogin(page)
  await openCreateForm(page)
  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')
  await page.getByTestId('ds-save').click()
  await expect(page.getByText(id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })

  // 再次打开编辑：密码框应为空且给出「已设置，留空则不修改」提示
  await page.getByText(id, { exact: false }).first().locator('xpath=ancestor::tr').getByText('编辑').click()
  await expect(page.getByTestId('ds-password')).toHaveValue('')
  await page.getByTestId('ds-save').click()
  // 保存后抽屉关闭，无错误提示
  await expect(page.getByTestId('ds-save')).toBeHidden()
})
