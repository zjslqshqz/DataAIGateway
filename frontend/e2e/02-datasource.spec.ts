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

/** 建一个可连通的数据源；tags 通过表单里的 tags 模式多选框录入。 */
async function createSource(page: import('@playwright/test').Page, opts: { id: string; tags?: string[] }) {
  await openCreateForm(page)
  await page.getByTestId('ds-id').fill(opts.id)
  await page.getByTestId('ds-name').fill(`e2e ${opts.id}`)
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')
  for (const tag of opts.tags ?? []) {
    const select = page.getByTestId('ds-tags')
    await select.locator('input').fill(tag)
    await page.keyboard.press('Enter')
  }
  // 标签下拉展开时按 Escape 会连抽屉一起关掉；点回名称输入框即可收起下拉。
  await page.getByTestId('ds-name').click()
  await page.getByTestId('ds-save').click()
  await expect(page.getByText(opts.id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })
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

test('MySQL 未填数据库不能保存（§47.3）', async ({ page }) => {
  const id = uniqueId('e2e-mysql')
  await uiLogin(page)
  await openCreateForm(page)

  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-type').click()
  await page
    .locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')
    .filter({ hasText: 'mysql' })
    .first()
    .click()
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('3306')
  await page.getByTestId('ds-username').fill('root')
  await page.getByTestId('ds-password').fill('secret')

  // 不填 database：前端必须先拦下，抽屉保持打开
  await page.getByTestId('ds-save').click()
  await expect(page.getByText('MySQL 数据源必须填写数据库（库名）')).toBeVisible({ timeout: 5_000 })
  await expect(page.getByTestId('ds-save')).toBeVisible()

  // 补上数据库后表单校验放行（连接是否可达不影响保存）
  await page.getByTestId('ds-database').fill('test')
  await page.getByTestId('ds-save').click()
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

/** §36：标签创建、列表展示、多标签 AND 筛选与设置页改名级联。 */
test('标签：创建带标签 → 列表展示 → 多标签 AND 筛选 → 改名级联', async ({ page }) => {
  const a = uniqueId('e2e-tag-a')
  const b = uniqueId('e2e-tag-b')
  const tagA = uniqueId('prod')
  const tagB = uniqueId('core')

  await uiLogin(page)
  await createSource(page, { id: a, tags: [tagA, tagB] })
  await createSource(page, { id: b, tags: [tagA] })

  await page.goto('/datasource')
  await page.reload() // 标签选项在页面挂载时加载，重载后再筛

  await page.getByTestId('ds-tag-filter').click()
  for (const tag of [tagA, tagB]) {
    const option = page
      .locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')
      .filter({ hasText: tag })
      .first()
    await option.waitFor({ state: 'visible', timeout: 10_000 })
    await option.click()
  }
  await page.keyboard.press('Escape')
  // 标签选择只改本地筛选状态，点「搜索」才会请求后端。
  await page.getByTestId('ds-search').click()

  // AND：只有同时带两个标签的数据源留下
  await expect(page.getByText(a, { exact: false }).first()).toBeVisible({ timeout: 10_000 })
  await expect(page.getByText(b, { exact: false })).toHaveCount(0)

  // 设置页改名 → 数据源列表同步
  const renamed = tagA + 'r'
  await page.goto('/settings')
  await page.getByRole('tab', { name: '标签管理' }).click()
  const tagRow = page.locator('[data-testid="settings-tags-table"] tr', { hasText: tagA }).first()
  await expect(tagRow).toBeVisible({ timeout: 10_000 })
  await tagRow.getByText('编辑').click()
  await page.getByTestId('settings-tag-rename-input').fill(renamed)
  await page.locator('.ant-modal-footer button.ant-btn-primary:visible').click()
  await expect(page.getByTestId('settings-tag-rename-input')).toBeHidden()

  await page.goto('/datasource')
  await expect(page.getByText(renamed, { exact: true }).first()).toBeVisible({ timeout: 10_000 })
})
