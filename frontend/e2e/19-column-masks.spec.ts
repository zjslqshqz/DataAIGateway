import { expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * B4 列级脱敏（interfaces §25）：数据源列表 → 列脱敏抽屉 → 添加/删除 → 重开可见。
 * 只验证 UI 往返，掩码生效由后端单测与 db-tests 覆盖。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('列脱敏：添加 email → 保存 → 重开可见 → 删除', async ({ page }) => {
  const id = uniqueId('e2e-mask')
  await uiLogin(page)
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()
  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')
  await page.getByTestId('ds-save').click()
  await expect(page.getByText(id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })

  const row = page.locator('tr', { hasText: id }).first()
  await row.getByTestId('ds-mask').click()
  await page.getByTestId('mask-column').fill('email')
  await page.getByTestId('mask-add').click()

  // §25.8 试算：**保存之前**就能看到效果，靠显式传 strategy（库里此刻没有这条掩码）
  const maskRow = page.locator('[data-testid="mask-table"] tr', { hasText: 'email' }).first()
  // 并行下新增行渲染可能晚于点击，先等行出现再操作下拉。
  await expect(maskRow).toBeVisible({ timeout: 15_000 })
  await maskRow.locator('.ant-select').click()
  const keepEnds = page.locator('.ant-select-item-option').filter({ hasText: '保留首尾' })
  // 下拉展开有 antd 动效，选项在动画期间会被判定 not stable / 重挂。
  // 直接派发 click（跳过 actionability 的稳定性等待），仍走组件自身的点击处理。
  await keepEnds.waitFor({ state: 'visible', timeout: 10_000 })
  await keepEnds.dispatchEvent('click')
  await page.getByTestId('mask-preview').first().click()
  await page.getByTestId('mask-preview-input').fill('alice@example.com')
  await page.getByTestId('mask-preview-run').click()
  await expect(page.getByTestId('mask-preview-result')).toHaveText('al*************om')
  await page.locator('.ant-modal-close').click()

  await page.getByTestId('mask-save').click()
  await expect(page.getByText('email', { exact: true })).toBeVisible()

  // 重开抽屉：配置已落库
  await page.keyboard.press('Escape')
  await row.getByTestId('ds-mask').click()
  await expect(page.getByText('email', { exact: true })).toBeVisible()

  // 删除并保存后回到空态
  await page.getByTestId('mask-remove').first().click()
  await page.getByTestId('mask-save').click()
  await expect(page.getByText('email', { exact: true })).toHaveCount(0)
})

/** §37：设置页建策略 → 数据源绑定 → 继承规则可见 → 本地覆盖打标。 */
test('脱敏策略：建策略 → 绑定 → 继承规则 → 本地覆盖标记', async ({ page }) => {
  const id = uniqueId('e2e-mask-policy')
  const policyName = uniqueId('e2e-policy')

  await uiLogin(page)
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()
  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill('127.0.0.1')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')
  await page.getByTestId('ds-save').click()
  await expect(page.getByText(id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })

  // --- 设置页建策略 -------------------------------------------------------
  await page.goto('/settings')
  await page.getByRole('tab', { name: '脱敏策略' }).click()
  await page.getByTestId('mask-policy-create').click()
  const policyModal = page.locator('.ant-modal', { has: page.getByTestId('mask-policy-name') })
  await expect(policyModal).toBeVisible()
  await page.getByTestId('mask-policy-name').fill(policyName)
  await page.getByTestId('mask-policy-add-rule').click()
  await policyModal.locator('.rule-row input').first().fill('email')
  await policyModal.locator('.ant-modal-footer button.ant-btn-primary').click()
  await expect(policyModal).toBeHidden()
  await expect(
    page.locator('[data-testid="mask-policies-table"] tr', { hasText: policyName }).first(),
  ).toBeVisible({ timeout: 10_000 })

  // --- 数据源绑定 ---------------------------------------------------------
  await page.goto('/datasource')
  const row = page.locator('tr', { hasText: id }).first()
  await row.getByTestId('ds-mask').click()
  await page.getByTestId('mask-policy-select').click()
  const option = page
    .locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')
    .filter({ hasText: policyName })
    .first()
  await option.waitFor({ state: 'visible', timeout: 10_000 })
  await option.click()

  // 继承的规则出现在抽屉里，并带「覆盖策略」标记的本地行
  await expect(page.locator('.ant-alert', { hasText: policyName })).toBeVisible({ timeout: 10_000 })
  await expect(page.locator('.policy-rules .ant-tag', { hasText: 'email' })).toBeVisible()
  await page.getByTestId('mask-column').fill('email')
  await page.getByTestId('mask-add').click()
  await expect(page.getByText('覆盖策略')).toBeVisible({ timeout: 10_000 })
})
/** §37：设置页用 JSON 批量导入脱敏规则。 */
test('脱敏策略：JSON 批量导入规则', async ({ page }) => {
  const policyName = uniqueId('e2e-policy-json')

  await uiLogin(page)
  await page.goto('/settings')
  await page.getByRole('tab', { name: '脱敏策略' }).click()
  await page.getByTestId('mask-policy-create').click()
  const policyModal = page.locator('.ant-modal', { has: page.getByTestId('mask-policy-name') })
  await expect(policyModal).toBeVisible()
  await page.getByTestId('mask-policy-name').fill(policyName)
  await page.getByTestId('mask-policy-mode-json').click()

  const rules = [
    { column: 'phone', strategy: 'partial' },
    { column: 'email', strategy: 'full' },
    { column: 'id_card', strategy: 'null' },
  ]
  await page.getByTestId('mask-policy-json').fill(JSON.stringify(rules, null, 2))
  await policyModal.locator('.ant-modal-footer button.ant-btn-primary').click()
  await expect(policyModal).toBeHidden()

  const row = page.locator('[data-testid="mask-policies-table"] tr', { hasText: policyName }).first()
  await expect(row).toBeVisible({ timeout: 10_000 })

  // 重开：JSON 模式保留完整规则数组
  await row.getByText('编辑').click()
  await expect(policyModal).toBeVisible()
  await page.getByTestId('mask-policy-mode-json').click()
  const text = await page.getByTestId('mask-policy-json').inputValue()
  expect(text).toContain('phone')
  expect(text).toContain('email')
  expect(text).toContain('id_card')
})
