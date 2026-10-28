import { expect, apiLogin, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * M12 P1 —— 特权写操作（`interfaces.md` §20.7 #3/#4）。
 *
 * 覆盖三件事：
 * 1. 数据源表单的「允许写操作（危险）」开关：默认关、只读时拒绝开启、开启需二次确认；
 * 2. 后端校验：`write_enabled = true` 与 `readonly = true` 同时出现 ⇒ 400（§20.2 #2）；
 * 3. 默认全关：即使数据源可写，全局开关关着时 `<ds>_execute_statement` 不在
 *    `tools/list` 里（§20.1 #2 / §20.8「升级后行为零变化」）。
 *
 * 全局开关是**配置**（`mcp.privileged_write_enabled`），不能在页面里打开，因此
 * 「显式启用策略后工具可见」只在以该开关为 true 起的 stack 上跑（`E2E_PRIVILEGED_WRITE=1`）。
 *
 * 第 3 条要看到只读工具，数据源必须连得上真库：地址取 `E2E_PG_HOST` / `E2E_PG_PORT`
 * （缺省 `127.0.0.1:5432`，与 docker-compose.dev / CI 的 postgres 一致）。
 */

const PG_HOST = process.env.E2E_PG_HOST ?? '127.0.0.1'
const PG_PORT = Number(process.env.E2E_PG_PORT ?? 5432)

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

/** 后端管理 API 建数据源（密码走 `password` 字段，服务端加密落库）。 */
async function createSource(
  request: import('@playwright/test').APIRequestContext,
  token: string,
  id: string,
  writable: boolean,
) {
  return request.post('/api/v1/datasources', {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
    data: {
      id,
      name: `e2e ${id}`,
      db_type: 'postgres',
      host: PG_HOST,
      port: PG_PORT,
      database: 'postgres',
      username: 'postgres',
      password: 'postgres',
      readonly: !writable,
      write_enabled: writable,
      allowed_schemas: [],
      status: 'enabled',
    },
  })
}

async function listToolNames(
  request: import('@playwright/test').APIRequestContext,
  token: string,
): Promise<string[]> {
  const res = await request.get('/api/v1/mcp/tools', {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
  expect(res.ok()).toBeTruthy()
  const body = (await res.json()) as { data?: { name: string }[] }
  return (body.data ?? []).map((t) => t.name)
}

/**
 * 注册表按指纹对账（§9.5.1，最长 30s）后才把新数据源的工具放进 `tools/list`，
 * 所以这里用轮询而不是固定等待。
 */
async function expectToolVisible(
  request: import('@playwright/test').APIRequestContext,
  token: string,
  toolName: string,
) {
  await expect
    .poll(() => listToolNames(request, token), { timeout: 45_000, intervals: [500, 1000, 2000] })
    .toContain(toolName)
}

async function openCreateForm(page: import('@playwright/test').Page) {
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()
  await expect(page.getByTestId('ds-save')).toBeVisible()
}

test('只读数据源点「允许写操作」被拒，开关保持关闭', async ({ page }) => {
  await uiLogin(page)
  await openCreateForm(page)

  const writeSwitch = page.getByTestId('ds-write-enabled')
  await expect(writeSwitch).not.toBeChecked()

  // 表单默认 readonly = true ⇒ §20.2 #2 的互斥约束在 UI 上先拦一层
  await writeSwitch.click()
  await expect(page.getByText('开启写操作前请先关闭「只读」')).toBeVisible()
  await expect(writeSwitch).not.toBeChecked()
})

test('关闭只读 → 开启写操作需二次确认 → 保存后回显可写', async ({ page }) => {
  const id = uniqueId('e2e-write')
  await uiLogin(page)
  await openCreateForm(page)

  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill(PG_HOST)
  await page.getByTestId('ds-port').fill(String(PG_PORT))
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')

  // 只读默认开；先关掉才允许写
  await page.getByTestId('ds-readonly').click()
  const writeSwitch = page.getByTestId('ds-write-enabled')
  await writeSwitch.click()

  // 二次确认：先取消 ⇒ 保持关闭；再确认 ⇒ 打开
  await expect(page.getByText('确认开启写操作？')).toBeVisible()
  // antd 会在两字中文按钮里插空格（「取 消」），故用正则；抽屉页脚也有「取消」，须限定在弹窗内
  await page
    .getByRole('dialog')
    .getByRole('button', { name: /取\s*消/ })
    .click()
  await expect(writeSwitch).not.toBeChecked()

  await writeSwitch.click()
  await page.getByRole('button', { name: '确认开启' }).click()
  await expect(writeSwitch).toBeChecked()

  await page.getByTestId('ds-save').click()
  await expect(page.getByTestId('ds-save')).toBeHidden({ timeout: 15_000 })

  // 回显：重新打开编辑，写开关仍为开
  await page.getByText(id, { exact: false }).first().locator('xpath=ancestor::tr').getByText('编辑').click()
  await expect(page.getByTestId('ds-write-enabled')).toBeChecked()
})

test('write_enabled 与 readonly 同时为真 ⇒ 400（§20.2 #2）', async ({ request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录失败，无法调用管理 API').toBeTruthy()
  const res = await request.post('/api/v1/datasources', {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
    data: {
      id: uniqueId('e2e-bad-write'),
      name: 'e2e bad write',
      db_type: 'postgres',
      host: PG_HOST,
      port: PG_PORT,
      database: 'postgres',
      username: 'postgres',
      password: 'postgres',
      readonly: true,
      write_enabled: true,
    },
  })
  expect(res.status()).toBe(400)
  const body = (await res.json()) as { message?: string }
  expect(body.message ?? '').toContain('write_enabled')
})

test('默认全关：可写数据源也不出现 execute_statement（全局开关关闭时）', async ({ request }) => {
  test.skip(process.env.E2E_PRIVILEGED_WRITE === '1', 'stack 已打开全局写开关，改由下面的用例覆盖')
  const token = await apiLogin(request)
  expect(token).toBeTruthy()
  const id = uniqueId('e2e-ro')
  const created = await createSource(request, token!, id, true)
  expect(created.ok(), await created.text()).toBeTruthy()

  // 只读工具在（证明列表确实含该数据源）
  await expectToolVisible(request, token!, `${id}_list_tables`)
  // 写工具不在：全局开关 + 显式策略两道门都还关着
  expect(await listToolNames(request, token!)).not.toContain(`${id}_execute_statement`)
})

test('显式启用策略后工具出现，且带危险标记', async ({ request, page }) => {
  test.skip(
    process.env.E2E_PRIVILEGED_WRITE !== '1',
    '需要以 mcp.privileged_write_enabled=true 起的 stack（见 docs/interfaces.md §20.1）',
  )
  const token = await apiLogin(request)
  expect(token).toBeTruthy()
  const id = uniqueId('e2e-write-on')
  const created = await createSource(request, token!, id, true)
  expect(created.ok(), await created.text()).toBeTruthy()
  const toolName = `${id}_execute_statement`

  // 未配置策略 ⇒ 仍不可见（§20.1 #2 的唯一例外）
  await expectToolVisible(request, token!, `${id}_list_tables`)
  expect(await listToolNames(request, token!)).not.toContain(toolName)

  const put = await request.put(`/api/v1/mcp/tools/${toolName}/policy`, {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
    data: { enabled: true, confirm_required: false },
  })
  expect(put.ok(), await put.text()).toBeTruthy()

  await expectToolVisible(request, token!, toolName)

  // 页面：危险标记可见。工具按数据源分组折叠，先展开该数据源所在面板。
  await uiLogin(page)
  await page.goto('/mcp-tools')
  const item = page.getByTestId('mcp-tool').filter({ hasText: toolName })
  if (!(await item.isVisible().catch(() => false))) {
    await page.locator('.ant-collapse-header').filter({ hasText: id }).first().click()
  }
  await expect(item).toContainText('危险')
})
