import { DatabaseSync } from 'node:sqlite'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  apiLogin,
  createDatasource,
  deleteDatasource,
  expect,
  fillSqlEditor,
  hasStack,
  STACK_HINT,
  test,
  uiLogin,
  uniqueId,
} from './helpers'

/**
 * Issue #359 / 计划 §2：独立 SQL 编辑器（P1 只读）。
 * 选源 → 预检 → 执行 → 结果表格 → 历史记录。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('SQL 编辑器：选源 → 预检通过 → 执行 → 结果与历史', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-sql-editor-'))
  const file = join(dir, 'editor.db')
  const db = new DatabaseSync(file)
  db.exec(`
    CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT, price REAL);
    INSERT INTO products (id, name, price) VALUES (1, 'alpha', 1.5), (2, 'beta', 2.5);
  `)
  db.close()

  const id = uniqueId('e2e-sql-editor')
  const status = await createDatasource(request, token!, {
    id,
    name: id,
    db_type: 'sqlite',
    database: file,
    credential_ref: { type: 'env', var: 'E2E_UNUSED' },
    readonly: true,
  })
  expect(status, '创建 SQLite 数据源').toBe(200)

  const writableIds: string[] = []
  try {
    await uiLogin(page)
    await page.goto('/sql-editor')
    await page.getByTestId('sql-editor-datasource').click()
    await page.locator('.ant-select-item-option').filter({ hasText: id }).first().click()
    await expect(page.getByTestId('sql-editor')).toBeVisible()

    await fillSqlEditor(page, 'SELECT name FROM products ORDER BY id')
    await expect(page.getByTestId('sql-editor-precheck-ok')).toBeVisible({ timeout: 10_000 })

    await page.getByTestId('sql-editor-run').click()
    const table = page.getByTestId('sql-editor-result-table')
    await expect(table).toBeVisible({ timeout: 15_000 })
    await expect(table.getByText('alpha', { exact: true })).toBeVisible()
    await expect(table.getByText('beta', { exact: true })).toBeVisible()

    const history = page.getByTestId('sql-editor-history')
    await expect(history).toBeVisible()
    await expect(history.getByText('SELECT name FROM products ORDER BY id')).toBeVisible()

    // P1b: multi-tab drafts survive a reload; run-current tracks the statement.
    await page.getByTestId('sql-editor-tab-add').click()
    await expect(page.getByTestId('sql-editor-tab')).toHaveCount(2)
    await page.reload()
    await expect(page.getByTestId('sql-editor-tab')).toHaveCount(2, { timeout: 15_000 })
    await fillSqlEditor(page, 'SELECT 1')
    await expect(page.getByTestId('sql-editor-run-current')).toBeEnabled()

    // Read-only source: the write-mode switch stays hidden.
    await expect(page.getByTestId('sql-editor-write-mode')).toHaveCount(0)

    // Writable SQLite source exposes the danger switch and hides the precheck.
    const writableId = uniqueId('e2e-sql-write')
    const writableFile = join(dir, 'writable.db')
    const writableDb = new DatabaseSync(writableFile)
    writableDb.exec('CREATE TABLE t (id INTEGER PRIMARY KEY)')
    writableDb.close()
    const writableStatus = await createDatasource(request, token!, {
      id: writableId,
      name: writableId,
      db_type: 'sqlite',
      database: writableFile,
      credential_ref: { type: 'env', var: 'E2E_UNUSED' },
      readonly: false,
      write_enabled: true,
    })
    expect(writableStatus, '创建可写 SQLite 数据源').toBe(200)
    writableIds.push(writableId)

    // The page loaded its source list before this API-created row existed.
    await page.reload()
    await expect(page.getByTestId('sql-editor-datasource')).toBeVisible()
    await page.getByTestId('sql-editor-datasource').click()
    await page.locator('.ant-select-item-option').filter({ hasText: writableId }).first().click()
    await expect(page.getByTestId('sql-editor-write-mode')).toBeVisible({ timeout: 10_000 })
    await page.getByTestId('sql-editor-write-mode').click()
    await expect(page.getByTestId('sql-editor-write-alert')).toBeVisible()
    await expect(page.getByTestId('sql-editor-precheck-ok')).toHaveCount(0)
  } finally {
    await deleteDatasource(request, token!, id)
    for (const writableId of writableIds) {
      await deleteDatasource(request, token!, writableId)
    }
    rmSync(dir, { recursive: true, force: true })
  }
})

test('SQL 编辑器：Schema 浏览器内部滚动，表结构在弹窗中查看', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-sql-browser-'))
  const file = join(dir, 'browser.db')
  const db = new DatabaseSync(file)
  for (let i = 0; i < 40; i += 1) {
    db.exec(`CREATE TABLE t_${String(i).padStart(2, '0')} (id INTEGER PRIMARY KEY, v TEXT);`)
  }
  const wideCols = Array.from({ length: 40 }, (_, i) => `col_${String(i).padStart(2, '0')} TEXT`)
  db.exec(`CREATE TABLE wide (id INTEGER PRIMARY KEY, ${wideCols.join(', ')});`)
  db.close()

  const id = uniqueId('e2e-sql-browser')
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
    await page.goto(`/sql-editor?ds=${id}`)
    await expect(page.getByTestId('sql-editor')).toBeVisible()

    await page.getByTestId('catalog-load').click()
    const browser = page.getByTestId('schema-tree-scroll')
    const schemaNode = browser.locator('.ant-tree-treenode:not([aria-hidden="true"])').first()
    await expect(schemaNode).toBeVisible({ timeout: 10_000 })

    // 表多时由浏览器内部滚动，而不是把页面撑长
    await schemaNode.locator('.ant-tree-switcher').click()
    await expect(browser.getByText('wide', { exact: true })).toBeVisible({ timeout: 10_000 })
    await expect
      .poll(() => browser.evaluate((el) => el.scrollHeight - el.clientHeight), { timeout: 10_000 })
      .toBeGreaterThan(0)

    // 表结构不在窄列内展开，改为弹窗
    await expect(page.getByTestId('catalog-columns')).toHaveCount(0)
    await browser.getByText('wide', { exact: true }).click()
    const modal = page.getByTestId('catalog-table-modal')
    await expect(modal).toBeVisible({ timeout: 10_000 })
    await expect(modal.getByTestId('catalog-columns')).toContainText('col_39')
    // 列多时弹窗内容区自身滚动，且不超出视口
    const modalBody = page.locator('.ant-modal-body')
    await expect
      .poll(() => modalBody.evaluate((el) => el.scrollHeight - el.clientHeight), { timeout: 10_000 })
      .toBeGreaterThan(0)
    const viewport = page.viewportSize()
    const box = await modalBody.boundingBox()
    expect(box, '弹窗可见').not.toBeNull()
    expect(box!.height).toBeLessThanOrEqual(viewport!.height * 0.6 + 2)

    await page.locator('.ant-modal-close').click()
    await expect(modal).toHaveCount(0)
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})
