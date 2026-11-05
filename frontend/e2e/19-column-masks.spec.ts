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
