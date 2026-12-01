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
 * §54 P2：生成确定性文档 → 编辑 → 发布 → MCP 资源可读。
 * 只使用元数据，不需要 seed 数据。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('生成、编辑并发布数据源文档，MCP 资源立即可读', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-docs-'))
  const file = join(dir, 'docs.db')
  const db = new DatabaseSync(file)
  db.exec(`
    CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, phone TEXT);
    CREATE TABLE orders (id INTEGER PRIMARY KEY, total INTEGER);
  `)
  db.close()

  const id = uniqueId('e2e-docs')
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
    await row.getByTestId('ds-docs').click()

    await page.getByTestId('docs-generate').click()
    await expect(page.getByTestId('docs-status')).toContainText('草稿', { timeout: 20_000 })

    await page.getByTestId('docs-table-list').getByText('main.users').click()
    await expect(page.getByTestId('docs-content')).toHaveValue(/email/, { timeout: 10_000 })

    await page.getByTestId('docs-content').fill('# main.users\n\ne2e edited docs')
    await page.getByTestId('docs-save').click()
    await expect(page.getByText('已保存')).toBeVisible({ timeout: 10_000 })

    await page.getByTestId('docs-publish').click()
    await page.locator('.ant-popover:not(.ant-popover-hidden) button.ant-btn-primary').click()
    await expect(page.getByTestId('docs-status')).toContainText('已发布', { timeout: 10_000 })

    const docs = await request.post('/api/v1/mcp/resources/read', {
      headers: { authorization: `Bearer ${token}` },
      data: { uri: `db://${id}/docs` },
    })
    expect(docs.ok()).toBeTruthy()
    const docsBody = (await docs.json()) as { data?: { text?: string } }
    expect(docsBody.data?.text).toContain('main.users')

    const table = await request.post('/api/v1/mcp/resources/read', {
      headers: { authorization: `Bearer ${token}` },
      data: { uri: `db://${id}/table/main/users/doc` },
    })
    expect(table.ok()).toBeTruthy()
    const tableBody = (await table.json()) as { data?: { text?: string; mime_type?: string } }
    expect(tableBody.data?.mime_type).toBe('text/markdown')
    expect(tableBody.data?.text).toContain('e2e edited docs')
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})

test('多表文档：发布按钮常驻抽屉底部，内容区单一滚动条滚动', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()

  const dir = mkdtempSync(join(tmpdir(), 'dai-docs-many-'))
  const file = join(dir, 'many.db')
  const db = new DatabaseSync(file)
  for (let i = 0; i < 40; i += 1) {
    db.exec(`CREATE TABLE t_${i} (id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT);`)
  }
  db.close()

  const id = uniqueId('e2e-docs-many')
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
    await row.getByTestId('ds-docs').click()

    await page.getByTestId('docs-generate').click()
    await expect(page.getByTestId('docs-status')).toContainText('草稿', { timeout: 20_000 })

    const drawer = page.locator('.ant-drawer-content')
    const body = drawer.locator('.ant-drawer-body')
    // 40 张表必须撑出抽屉内容区滚动条（整页单一滚动容器）
    await expect
      .poll(() => body.evaluate((el) => el.scrollHeight - el.clientHeight), { timeout: 10_000 })
      .toBeGreaterThan(0)

    // 发布按钮常驻抽屉底部：初始即位于抽屉可视区内，不被表格顶到视口外
    const publish = page.getByTestId('docs-publish')
    await expect(publish).toBeVisible()
    const drawerBox = await drawer.boundingBox()
    const btnBox = await publish.boundingBox()
    expect(drawerBox, '抽屉可见').not.toBeNull()
    expect(btnBox, '发布按钮可见').not.toBeNull()
    expect(btnBox!.y + btnBox!.height).toBeLessThanOrEqual(drawerBox!.y + drawerBox!.height + 1)

    // 滚到底后按钮位置不变（footer 固定在抽屉底部，不随 body 滚动）
    const before = btnBox!.y
    await body.evaluate((el) => el.scrollTo(0, el.scrollHeight))
    const after = (await publish.boundingBox())!.y
    expect(Math.abs(after - before)).toBeLessThanOrEqual(1)
  } finally {
    await deleteDatasource(request, token!, id)
    rmSync(dir, { recursive: true, force: true })
  }
})
