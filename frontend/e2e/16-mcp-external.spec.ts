import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { Page } from '@playwright/test'

/**
 * 外部 MCP 目标页 `/mcp-external`（契约 `docs/interfaces.md §18.3`）。
 *
 * 覆盖：列表 → 新建目标（name + url）→ 列表出现 → 删除（二次确认）→ 消失。
 *
 * 两点与「直觉」不同，均以冻结契约为准：
 * - **只支持 http**：`POST /api/v1/mcp/external` 对其它传输形态（如 stdio）入口即 400，
 *   故页面表单不再提供选择项，请求体恒为 `transport: 'http'`。
 * - **不可达 URL 也能登记成功**：`GET` 是**登记表**视图，远端探测失败（降级）只影响
 *   `tools/list` / `tools/call`，不改变登记结果。因此这里**不**断言工具可见。
 *
 * 前端路由 `/mcp-external` 仅 admin 可见（routes.ts meta.roles），e2e 用 admin/admin123。
 */

const EXTERNAL_PATH = '/api/v1/mcp/external'

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

/** 回到第 1 页（客户端分页，点击不触发重新拉取）。 */
async function gotoFirstPage(page: Page) {
  const first = page.locator('.ant-pagination-item-1')
  if ((await first.count()) === 0) return
  if (!(await first.evaluate((el) => el.classList.contains('ant-pagination-item-active')))) {
    await first.click()
    await expect(first).toHaveClass(/ant-pagination-item-active/)
  }
}

/**
 * 跨页查找目标行（返回是否找到）。
 *
 * 后端 `list_by_tenant` 按 `created_at ASC` 返回、页面用客户端分页（每页 20），
 * 新建行可能落在**末页**，所以断言不能只看第 1 页；扫描与排序无关、页数上限 30。
 */
async function hasTargetRow(page: Page, name: string): Promise<boolean> {
  const row = page.getByRole('row', { name: new RegExp(name) })
  await gotoFirstPage(page)
  for (let i = 0; i < 30; i++) {
    if ((await row.count()) > 0) return true
    const next = page.locator('.ant-pagination-next:not(.ant-pagination-disabled)')
    if ((await next.count()) === 0) break
    const active = page.locator('.ant-pagination-item-active')
    const before = await active.textContent()
    await next.click()
    await expect(active).not.toHaveText(before ?? '')
  }
  return (await row.count()) > 0
}

test('外部 MCP 目标：列表 → 新建 → 出现 → 删除（二次确认）→ 消失', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 令牌才能做兜底清理与接口侧断言').toBeTruthy()

  await uiLogin(page)
  await page.goto('/mcp-external')
  await expect(page.getByTestId('ext-create')).toBeVisible({ timeout: 15_000 })

  const name = uniqueId('e2e-ext')
  // 不可达端点：登记表视图下依然能登记成功（§18.3），刷新时该目标降级为 unreachable。
  const url = 'http://127.0.0.1:9/mcp'
  let createdId = ''

  try {
    // --- 新建 -------------------------------------------------------------
    await page.getByTestId('ext-create').click()
    const drawer = page.locator('.ant-drawer', { has: page.getByTestId('ext-name') })
    await expect(drawer).toBeVisible()

    // 表单不得再出现 stdio 等其它传输形态（本期仅 http）
    await expect(drawer.getByText('stdio')).toHaveCount(0)
    await expect(drawer.getByTestId('ext-transport')).toHaveText('HTTP')

    await page.getByTestId('ext-name').fill(name)
    await page.getByTestId('ext-url').fill(url)

    const [createResponse] = await Promise.all([
      page.waitForResponse((r) => r.url().includes(EXTERNAL_PATH) && r.request().method() === 'POST'),
      drawer.getByTestId('ext-save').click(),
    ])
    expect(createResponse.status(), '登记外部目标应为 200').toBe(200)
    // wire 上只可能发 http：把表单里的传输选择加回去时这条先红
    expect(createResponse.request().postDataJSON()).toMatchObject({ name, url, transport: 'http' })

    createdId = ((await createResponse.json()) as { data?: { id?: string } }).data?.id ?? ''
    expect(createdId, 'POST 响应应带回新建目标 id').toBeTruthy()
    // 与 02-datasource 一致：抽屉关闭后内容可能仍留在 DOM，断言按钮隐藏而非抽屉根节点
    await expect(page.getByTestId('ext-save')).toBeHidden()

    // 列表出现（可能在末页），并渲染 url / 传输 / 状态
    await expect.poll(() => hasTargetRow(page, name), { timeout: 15_000 }).toBe(true)
    const row = page.getByRole('row', { name: new RegExp(name) })
    await expect(row).toContainText(url)
    await expect(row.locator('.ant-tag').nth(0)).toHaveText('http')
    await expect(row.locator('.ant-tag').nth(1)).toHaveText('启用')

    // 接口侧：登记表里有它，且 transport 只能是 http
    const listed = await request.get(EXTERNAL_PATH, {
      headers: { Authorization: `Bearer ${token}` },
      failOnStatusCode: false,
    })
    expect(listed.status(), 'GET /api/v1/mcp/external 应为 200').toBe(200)
    const listedText = await listed.text()
    expect(listedText).toContain(name)
    expect(listedText).toContain('"transport":"http"')

    // --- 删除（popconfirm 二次确认）--------------------------------------
    await row.getByText('删除', { exact: true }).click()
    const [deleteResponse] = await Promise.all([
      page.waitForResponse((r) => r.url().includes(EXTERNAL_PATH) && r.request().method() === 'DELETE'),
      // 与 13-tenants 一致：popover 关闭后 DOM 仍在，需按「未隐藏的 popover」限定
      page.locator('.ant-popover:not(.ant-popover-hidden) button.ant-btn-primary').click(),
    ])
    expect(deleteResponse.status(), '删除外部目标应为 200').toBe(200)

    // UI 消失（跨页确认，避免「恰好停在别的页」误判）
    await expect.poll(() => hasTargetRow(page, name), { timeout: 10_000 }).toBe(false)

    // 接口侧：登记表里也没有了
    const after = await request.get(EXTERNAL_PATH, {
      headers: { Authorization: `Bearer ${token}` },
      failOnStatusCode: false,
    })
    expect(after.status()).toBe(200)
    expect(await after.text()).not.toContain(name)
  } finally {
    // 兜底清理：用例中途失败时也删掉自建目标，避免在 dev 库单调累积
    if (createdId) {
      await request.delete(`${EXTERNAL_PATH}/${createdId}`, {
        headers: { Authorization: `Bearer ${token}` },
        failOnStatusCode: false,
      })
    }
  }
})

/**
 * 反向用例：页面之所以不再提供传输选择，是因为接口对 stdio 直接 400（§18.3）。
 * 这条断言把「UI 收敛」与「后端行为」绑在一起——若后端重新放开 stdio，需要同时改页面。
 */
test('外部 MCP 目标：stdio 传输被入口拒绝（400），不落登记表', async ({ request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 令牌').toBeTruthy()

  const name = uniqueId('e2e-stdio')
  const res = await request.post(EXTERNAL_PATH, {
    headers: { Authorization: `Bearer ${token}` },
    data: { name, url: 'http://127.0.0.1:9/mcp', transport: 'stdio', enabled: true },
    failOnStatusCode: false,
  })
  expect(res.status(), 'stdio 应被入口拒绝').toBe(400)

  const listed = await request.get(EXTERNAL_PATH, {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
  expect(await listed.text()).not.toContain(name)
})
