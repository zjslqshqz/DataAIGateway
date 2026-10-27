import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { Page } from '@playwright/test'

/**
 * 多租户管理页 `/tenants`（B4，契约 `docs/interfaces.md §5.4`）。
 *
 * 前置：后端须为**含 `/api/v1/tenants` 的构建**（旧二进制路由缺失会 404）。
 * 租户是平台级资源——仅 `default` 租户的 admin 可管理，e2e 用 `admin/admin123`（default 租户）。
 *
 * 健壮性（t6）：
 * - 后端列表默认排序与分页（`created_at` 升/降序由后端定）都可能变，**断言不得依赖「新租户在第 1 页」**；
 *   故用 `locateTenantCell` 在（可选）分页控件上逐页向前找，排序与页大小无关。
 * - 用例在 `finally` 里兜底删除自建租户，避免失败时把 dev 库撑大（见 t11）。
 */

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

/**
 * 在 `/tenants` 列表里定位含 `name/id`（精确）的单元格。
 *
 * 与排序/页码无关：先看当前页；若存在服务端分页控件，回到第 1 页后**逐页向后扫描**，
 * 上到末页仍没有则返回原 locator（交由调用方的 `expect` 报清晰的失败）。
 */
async function locateTenantCell(page: Page, name: string) {
  const cell = page.getByRole('cell', { name, exact: true })
  if (await cell.count()) return cell

  const firstPage = page.locator('.ant-pagination-item-1')
  if (await firstPage.count()) {
    if (!(await firstPage.evaluate((el) => el.classList.contains('ant-pagination-item-active')))) {
      await firstPage.click()
      await page
        .locator('.ant-spin-spinning')
        .waitFor({ state: 'detached' })
        .catch(() => {})
    }
    for (let i = 0; i < 60; i++) {
      if (await cell.count()) return cell
      const next = page.locator('.ant-pagination-next:not(.ant-pagination-disabled)')
      if (!(await next.count())) break
      await next.click()
      await page
        .locator('.ant-spin-spinning')
        .waitFor({ state: 'detached' })
        .catch(() => {})
    }
  }
  return cell
}

test('租户管理：列表渲染，含 default 行且默认租户不可删', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/tenants')

  await expect(page.locator('.page-container').first()).toBeVisible({ timeout: 15_000 })
  await expect(page.getByRole('button', { name: '新建租户' })).toBeVisible()

  // 引导租户 `default` 必须在列表中
  const defaultRow = page.getByRole('row', { name: /default/ }).first()
  await expect(defaultRow).toBeVisible()

  // 默认租户的两个删除入口（普通 / 级联）都被置灰（`is-disabled`），不应可点
  await expect(defaultRow.locator('a.is-disabled').nth(0)).toContainText('删除')
  await expect(defaultRow.getByTestId('tenant-cascade')).toHaveClass(/is-disabled/)
})

test('租户管理：新建 → 重命名 → 删除 全链路', async ({ page, request }) => {
  await uiLogin(page)
  await page.goto('/tenants')
  await expect(page.getByRole('button', { name: '新建租户' })).toBeVisible({ timeout: 15_000 })

  const id = uniqueId('e2e-t')
  const name = `e2e 租户 ${id}`
  const renamed = `${name} 改`
  const token = await apiLogin(request)

  // antd 弹窗关闭后 DOM 仍保留 ⇒ 必须按「所属弹窗」限定，否则同时命中多个主按钮（strict mode violation）
  const createModal = page.locator('.ant-modal', { has: page.getByTestId('tenant-id') })
  const renameModal = page.locator('.ant-modal', { has: page.getByTestId('tenant-rename-name') })

  try {
    // 新建
    await page.getByTestId('tenant-create').click()
    await page.getByTestId('tenant-id').fill(id)
    await page.getByTestId('tenant-name').fill(name)
    // antd 会在两个汉字间插空格（「保 存」），故用 class 选择器而非文案匹配
    await createModal.locator('.ant-modal-footer button.ant-btn-primary').click()
    await expect(await locateTenantCell(page, id)).toBeVisible({ timeout: 10_000 })

    // 重命名（先定位承载该行的页，再在该行上操作）
    await page
      .getByRole('row', { name: new RegExp(id) })
      .getByText('编辑')
      .click()
    await page.getByTestId('tenant-rename-name').fill(renamed)
    await renameModal.locator('.ant-modal-footer button.ant-btn-primary').click()
    await expect(await locateTenantCell(page, renamed)).toBeVisible({ timeout: 10_000 })

    // 删除（popconfirm 二次确认）；新建的空租户可删
    // 精确匹配：同一行还有「级联删除」，子串匹配会同时命中两个入口
    await page
      .getByRole('row', { name: new RegExp(id) })
      .getByText('删除', { exact: true })
      .click()
    await page.locator('.ant-popover:not(.ant-popover-hidden) button.ant-btn-primary').click()
    await expect(page.getByRole('cell', { name: id, exact: true })).toHaveCount(0, { timeout: 10_000 })
  } finally {
    // 兜底清理：用例中途失败时也删掉自建租户，避免在 dev 库单调累积（见 t11）
    if (token) {
      await request.delete(`/api/v1/tenants/${encodeURIComponent(id)}`, {
        headers: { Authorization: `Bearer ${token}` },
        failOnStatusCode: false,
      })
    }
  }
})

/**
 * 级联删除控制台入口（BE4，契约 §5.4.1）。
 *
 * 只验证 UI 门槛，不依赖真实级联成功：e2e 栈通常未配置 `audit.archive_dir`，
 * 提交会 409，故用例在「确认按钮启用」后取消，不发出删除请求。
 */
test('租户管理：级联删除入口 → 弹窗 → 逐字符确认 → 取消', async ({ page, request }) => {
  const token = await apiLogin(request)
  const id = uniqueId('e2e-cascade')
  const name = `e2e 级联 ${id}`
  if (token) {
    await request.post('/api/v1/tenants', {
      headers: { Authorization: `Bearer ${token}` },
      data: { id, name },
      failOnStatusCode: false,
    })
  }

  try {
    await uiLogin(page)
    await page.goto('/tenants')
    await expect(page.getByRole('button', { name: '新建租户' })).toBeVisible({ timeout: 15_000 })

    // 非 default 租户行可见「级联删除」入口
    await expect(await locateTenantCell(page, id)).toBeVisible({ timeout: 10_000 })
    const row = page.getByRole('row', { name: new RegExp(id) })
    await expect(row.getByTestId('tenant-cascade')).toContainText('级联删除')

    // 打开弹窗
    await row.getByTestId('tenant-cascade').click()
    const modal = page.locator('.ant-modal', { has: page.getByTestId('tenant-cascade-confirm') })
    await expect(modal).toBeVisible()
    await expect(modal).toContainText('不可恢复')

    // 未输入 / 输入错误 id ⇒ 确认禁用；逐字符输入正确 id ⇒ 启用
    const input = page.getByTestId('tenant-cascade-confirm')
    const ok = modal.locator('.ant-modal-footer button.ant-btn-primary')
    await expect(ok).toBeDisabled()
    await input.fill(`${id}-wrong`)
    await expect(ok).toBeDisabled()
    await input.fill(id)
    await expect(ok).toBeEnabled()

    // 取消：不发出删除请求，租户仍在
    await modal.locator('.ant-modal-footer button:not(.ant-btn-primary)').click()
    await expect(modal).toBeHidden()
    await expect(page.getByRole('cell', { name: id, exact: true })).toBeVisible()
  } finally {
    if (token) {
      await request.delete(`/api/v1/tenants/${encodeURIComponent(id)}`, {
        headers: { Authorization: `Bearer ${token}` },
        failOnStatusCode: false,
      })
    }
  }
})
