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
  openTool,
  STACK_HINT,
  test,
  uiLogin,
  uniqueId,
} from './helpers'

/**
 * §52/§53 表名与列补全的跨库回归：
 * - SQLite：用 Node 内置 sqlite 建库文件，验证 main schema 的表名/列补全。
 * - MySQL：由 `deploy/ci/local-all.sh` 的 e2e 步骤起容器并 seed `mdb_a`/`mdb_b`，
 *   通过 E2E_MYSQL_* 注入；未注入时跳过（不把无 MySQL 的环境判红）。
 */

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('SQLite：main schema 的表名与列补全', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-sqlite-'))
  const file = join(dir, 'completion.db')
  const db = new DatabaseSync(file)
  db.exec(`
    CREATE TABLE t_one (a INTEGER, b TEXT);
    CREATE TABLE t_two (c INTEGER);
  `)
  db.close()

  const id = uniqueId('e2e-sqlite-comp')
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
    await openTool(page, `${id}_execute_query`)
    await page.waitForTimeout(1500)

    await fillSqlEditor(page, '')
    await page.keyboard.type('SELECT * FROM main.')
    const tooltip = page.locator('.cm-tooltip-autocomplete')
    await expect(tooltip).toBeVisible({ timeout: 5_000 })
    await expect(tooltip).toContainText('t_one')
    await expect(tooltip).toContainText('t_two')

    await page.keyboard.press('Escape')
    await fillSqlEditor(page, 'SELECT * FROM main.t_one')
    // 格式化不得破坏按需列加载：格式化后再取列。
    await page.getByTestId('sql-format').click()
    await expect(page.locator('.cm-content')).toContainText('SELECT')
    await page.locator('.cm-content').click()
    await page.keyboard.press('Control+End')
    await page.waitForTimeout(1200)
    await page.keyboard.type('.')
    await expect(tooltip).toBeVisible({ timeout: 5_000 })
    await expect(tooltip).toContainText('a')
    await expect(tooltip).toContainText('b')
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})

test('MySQL：非默认库的表名与列补全', async ({ page, request }) => {
  const host = process.env.E2E_MYSQL_HOST
  test.skip(!host, '未提供 E2E_MYSQL_HOST（local-all e2e 会启动 MySQL）')

  const schema = process.env.E2E_MYSQL_SCHEMA ?? 'mdb_b'
  const table = process.env.E2E_MYSQL_TABLE ?? 'tb'
  const column = process.env.E2E_MYSQL_COLUMN ?? 'code'
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const id = uniqueId('e2e-mysql-comp')
  const status = await createDatasource(request, token!, {
    id,
    name: id,
    db_type: 'mysql',
    host,
    port: Number(process.env.E2E_MYSQL_PORT ?? 3306),
    database: process.env.E2E_MYSQL_DATABASE ?? 'mdb_a',
    username: process.env.E2E_MYSQL_USER ?? 'root',
    password: process.env.E2E_MYSQL_PASSWORD ?? 'root',
    readonly: true,
    allowed_schemas: [],
  })
  expect(status, '创建 MySQL 数据源').toBe(200)

  try {
    await uiLogin(page)
    await openTool(page, `${id}_execute_query`)
    await page.waitForTimeout(1500)

    // 非默认库：只写 schema. 就要出现表名。
    await fillSqlEditor(page, '')
    await page.keyboard.type(`SELECT * FROM ${schema}.`)
    const tooltip = page.locator('.cm-tooltip-autocomplete')
    await expect(tooltip).toBeVisible({ timeout: 5_000 })
    await expect(tooltip).toContainText(table)

    await page.keyboard.press('Escape')
    await fillSqlEditor(page, `SELECT * FROM ${schema}.${table}`)
    await page.waitForTimeout(1200)
    await page.keyboard.type('.')
    await expect(tooltip).toBeVisible({ timeout: 5_000 })
    await expect(tooltip).toContainText(column)
  } finally {
    await deleteDatasource(request, token!, id)
  }
})
