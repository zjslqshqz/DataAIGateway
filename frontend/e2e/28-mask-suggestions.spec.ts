import { DatabaseSync } from 'node:sqlite'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  apiLogin,
  createDatasource,
  deleteDatasource,
  expect,
  hasStack,
  STACK_HINT,
  test,
  uiLogin,
  uniqueId,
} from './helpers'

/**
 * §55：规则建议 → 勾选 → 显式应用 → 落库。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('智能建议：勾选 email/password 后应用并落库', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-mask-suggest-'))
  const file = join(dir, 'masks.db')
  const db = new DatabaseSync(file)
  db.exec(`
    CREATE TABLE users (
      id INTEGER PRIMARY KEY,
      email TEXT,
      phone TEXT,
      password TEXT,
      token_count INTEGER
    );
  `)
  db.close()

  const id = uniqueId('e2e-mask-suggest')
  const status = await createDatasource(request, token!, {
    id,
    name: id,
    db_type: 'sqlite',
    database: file,
    credential_ref: { type: 'env', var: 'E2E_UNUSED' },
    readonly: true,
  })
  expect(status, '创建 SQLite 数据源').toBe(200)

  try {
    await uiLogin(page)
    await page.goto('/datasource')
    const row = page.getByText(id, { exact: false }).first().locator('xpath=ancestor::tr')
    await row.getByTestId('ds-mask').click()

    // §55 扫描范围：SQLite 只有 main，选中后仍能命中 email/password。
    await page.getByTestId('mask-scope-schemas').click()
    await page
      .locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')
      .filter({ hasText: 'main' })
      .first()
      .click()
    // 点标题收起下拉（Escape 会连抽屉一起关掉）。
    await page.locator('.ant-drawer-title').click()
    // 等 collapse / 下拉动画结束，避免按钮“不稳定”导致点击重试超时。
    await page.waitForTimeout(500)

    await page.getByTestId('mask-suggest').click()
    const table = page.getByTestId('mask-suggestion-table')
    await expect(table).toBeVisible({ timeout: 15_000 })
    // Issue #359: the result list keeps a fixed height and scrolls in the modal.
    await expect(table.locator('.ant-table-body')).toHaveCSS('max-height', '360px')
    await expect(table.getByText('email', { exact: true })).toBeVisible()
    await expect(table.getByText('password', { exact: true })).toBeVisible()
    await expect(table.getByText('token_count', { exact: true })).toHaveCount(0)

    await page.getByTestId('mask-suggest-check-email').click()
    await page.getByTestId('mask-suggest-check-password').click()
    await page.getByTestId('mask-suggest-apply').click()
    await expect(page.getByText(/已应用 2 条掩码/)).toBeVisible({ timeout: 10_000 })

    const masks = await page.getByTestId('mask-table')
    await expect(masks.getByText('email', { exact: true })).toBeVisible()
    await expect(masks.getByText('password', { exact: true })).toBeVisible()

    const persisted = await request.get(`/api/v1/datasources/${id}/column-masks`, {
      headers: { authorization: `Bearer ${token}` },
    })
    expect(persisted.ok()).toBeTruthy()
    const body = (await persisted.json()) as { data?: { items?: { column: string }[] } }
    const columns = (body.data?.items ?? []).map((item) => item.column)
    expect(columns).toEqual(expect.arrayContaining(['email', 'password']))
    expect(columns).not.toContain('token_count')
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})

/**
 * Issue #359 第 3 条：按置信度排序、应用前可改策略、保存为策略集并可绑定。
 */
test('智能建议：按置信度排序、可改策略、保存为策略集并绑定', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const auth = { authorization: `Bearer ${token}` }

  const dir = mkdtempSync(join(tmpdir(), 'dai-mask-policy-'))
  const file = join(dir, 'masks.db')
  const db = new DatabaseSync(file)
  db.exec(`CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT, password TEXT, note TEXT);`)
  db.close()

  const id = uniqueId('e2e-mask-policy')
  const status = await createDatasource(request, token!, {
    id,
    name: id,
    db_type: 'sqlite',
    database: file,
    credential_ref: { type: 'env', var: 'E2E_UNUSED' },
    readonly: true,
  })
  expect(status, '创建 SQLite 数据源').toBe(200)

  const policyName = uniqueId('e2e-policy')
  let policyId = ''
  try {
    const suggestRes = await request.post(`/api/v1/datasources/${id}/mask-suggestions`, {
      headers: auth,
      data: {},
    })
    expect(suggestRes.ok()).toBeTruthy()
    const suggestBody = (await suggestRes.json()) as {
      data: { items: { column: string; confidence: string }[] }
    }
    const rank: Record<string, number> = { high: 0, medium: 1 }
    const expected = [...suggestBody.data.items]
      .sort(
        (a, b) => (rank[a.confidence] ?? 9) - (rank[b.confidence] ?? 9) || a.column.localeCompare(b.column),
      )
      .map((item) => item.column)

    await uiLogin(page)
    await page.goto('/datasource')
    const row = page.getByText(id, { exact: false }).first().locator('xpath=ancestor::tr')
    await row.getByTestId('ds-mask').click()
    await page.getByTestId('mask-suggest').click()

    const table = page.getByTestId('mask-suggestion-table')
    await expect(table).toBeVisible({ timeout: 15_000 })
    const uiColumns = (await table.locator('tbody tr td:nth-child(2)').allInnerTexts())
      .map((text) => text.trim())
      .filter(Boolean)
    expect(uiColumns, '建议列表按置信度排序').toEqual(expected)

    // 应用前修改 email 的策略为置空。
    await page.getByTestId('mask-suggest-strategy-email').click()
    await page
      .locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')
      .filter({ hasText: '置空' })
      .first()
      .click()

    await page.getByTestId('mask-suggest-check-email').click()
    await page.getByTestId('mask-suggest-check-password').click()
    await page.getByTestId('mask-suggest-save-policy').click()
    await page.getByTestId('mask-policy-set-name').fill(policyName)
    await page.getByTestId('mask-policy-set-name').press('Enter')
    await expect(page.getByText(`已保存策略集「${policyName}」`)).toBeVisible({ timeout: 10_000 })

    const listRes = await request.get('/api/v1/mask-policies', { headers: auth })
    const listBody = (await listRes.json()) as { data: { items: { id: string; name: string }[] } }
    const created = listBody.data.items.find((item) => item.name === policyName)
    expect(created, '策略集应已创建').toBeTruthy()
    policyId = created!.id

    const detailRes = await request.get(`/api/v1/mask-policies/${policyId}`, { headers: auth })
    const detail = (await detailRes.json()) as {
      data: { rules: { column: string; strategy: string }[] }
    }
    expect(detail.data.rules.find((rule) => rule.column === 'email')?.strategy).toBe('null')

    const bindRes = await request.get(`/api/v1/datasources/${id}/mask-policy`, { headers: auth })
    const bind = (await bindRes.json()) as { data: { policy_id: string | null } }
    expect(bind.data.policy_id).toBe(policyId)
  } finally {
    await deleteDatasource(request, token!, id)
    if (policyId) {
      await request.delete(`/api/v1/mask-policies/${policyId}`, { headers: auth })
    }
    rmSync(dir, { recursive: true, force: true })
  }
})
