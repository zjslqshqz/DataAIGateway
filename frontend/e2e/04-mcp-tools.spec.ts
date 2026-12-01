import { DatabaseSync } from 'node:sqlite'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  apiLogin,
  createDatasource,
  deleteDatasource,
  expect,
  hasAny,
  hasStack,
  STACK_HINT,
  test,
  uiLogin,
  uniqueId,
} from './helpers'

/** 工具调用（optimization-plan §4.2-3）：选工具 → 调用 → 结果渲染 → 审计出现记录。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('选择工具 → 调用 → 结果渲染 → 审计出现记录', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/mcp-tools')

  const tools = page.getByTestId('mcp-tool')
  test.skip(!(await hasAny(tools)), '没有可用工具（需先注册数据源）')

  // 优先选无需参数的 list_schemas，避免必填参数导致调用失败
  const noArg = tools.filter({ hasText: 'list_schemas' })
  if ((await noArg.count()) > 0) await noArg.first().click()
  else await tools.first().click()

  await page.getByTestId('mcp-invoke').click()
  await expect(page.getByTestId('mcp-result')).toBeVisible({ timeout: 15_000 })

  await page.goto('/audit')
  // 审计表开启了横向滚动（AppListPage scroll-x），antd 会插入一行隐藏的
  // `ant-table-measure-row` 作为首个 tr，需排除掉再断言数据行。
  await expect(page.locator('tbody tr:not(.ant-table-measure-row)').first()).toBeVisible({
    timeout: 15_000,
  })
})

test('Schema 浏览器：内部滚动，表结构弹窗查看', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-mcp-browser-'))
  const file = join(dir, 'browser.db')
  const db = new DatabaseSync(file)
  for (let i = 0; i < 40; i += 1) {
    db.exec(`CREATE TABLE t_${String(i).padStart(2, '0')} (id INTEGER PRIMARY KEY, v TEXT);`)
  }
  const wideCols = Array.from({ length: 40 }, (_, i) => `col_${String(i).padStart(2, '0')} TEXT`)
  db.exec(`CREATE TABLE wide (id INTEGER PRIMARY KEY, ${wideCols.join(', ')});`)
  db.close()

  const id = uniqueId('e2e-mcp-browser')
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
    // 深链选中该数据源的工具组，Schema 浏览器随之绑定该源
    await page.goto(`/mcp-tools?tool=${id}_list_schemas`)
    await page.getByTestId('catalog-load').click()

    const browser = page.getByTestId('schema-tree-scroll')
    const schemaNode = browser.locator('.ant-tree-treenode:not([aria-hidden="true"])').first()
    await expect(schemaNode).toBeVisible({ timeout: 10_000 })
    await schemaNode.locator('.ant-tree-switcher').click()
    await expect(browser.getByText('wide', { exact: true })).toBeVisible({ timeout: 10_000 })

    // 表多时在浏览器内部滚动，不撑长页面
    await expect
      .poll(() => browser.evaluate((el) => el.scrollHeight - el.clientHeight), { timeout: 10_000 })
      .toBeGreaterThan(0)

    // 表结构改为弹窗
    await expect(page.getByTestId('catalog-columns')).toHaveCount(0)
    await browser.getByText('wide', { exact: true }).click()
    const modal = page.getByTestId('catalog-table-modal')
    await expect(modal).toBeVisible({ timeout: 10_000 })
    await expect(modal.getByTestId('catalog-columns')).toContainText('col_39')
    const modalBody = page.locator('.ant-modal-body')
    await expect
      .poll(() => modalBody.evaluate((el) => el.scrollHeight - el.clientHeight), { timeout: 10_000 })
      .toBeGreaterThan(0)
    await page.locator('.ant-modal-close').click()
    await expect(modal).toHaveCount(0)
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})
