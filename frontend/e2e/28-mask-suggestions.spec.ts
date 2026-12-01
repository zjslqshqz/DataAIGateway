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
