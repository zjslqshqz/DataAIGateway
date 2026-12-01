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
 * Issue #359 / 计划 §3：AI 会话工作台（P1：会话 CRUD 与上下文）。
 * 消息流式依赖外部模型；本 spec 只覆盖会话列表/新建/删除（后端 SSE 由真库用例覆盖）。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
  const token = await apiLogin(request)
  test.skip(!token, 'admin login failed')
  const res = await request.get('/api/v1/ai/sessions', {
    headers: { authorization: `Bearer ${token}` },
  })
  test.skip(res.status() === 404, 'AI sessions disabled in this environment')
})

test('AI 会话：新建 → 选中 → 删除', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/ai')

  // 未选会话时不显示输入区与发送设置，避免「输入了却发不出去」的误判
  await expect(page.getByTestId('ai-no-session')).toBeVisible()
  await expect(page.getByTestId('ai-input')).toHaveCount(0)
  await expect(page.getByTestId('ai-template-select')).toHaveCount(0)

  const title = uniqueId('e2e-ai')
  await page.getByTestId('ai-new-session').click()
  await page.getByTestId('ai-new-title').fill(title)
  await page.locator('.ant-modal-footer .ant-btn-primary').click()

  const list = page.getByTestId('ai-session-list')
  await expect(list.getByText(title)).toBeVisible({ timeout: 10_000 })
  await list.getByText(title).click()
  await expect(page.getByTestId('ai-messages')).toBeVisible()
  await expect(page.getByTestId('ai-input')).toBeVisible()

  const row = list.getByText(title).locator('xpath=ancestor::li')
  await row.getByTestId('ai-session-delete').click()
  await page.locator('.ant-popconfirm .ant-btn-primary').click()
  await expect(list.getByText(title)).toHaveCount(0, { timeout: 10_000 })
})

test('AI 提示词模板：新建 → 列表可见 → 删除', async ({ page }) => {
  await uiLogin(page)
  await page.goto('/ai')

  await page.getByTestId('ai-manage-templates').click()
  await page.getByTestId('ai-template-new').click()
  const name = uniqueId('e2e-tpl')
  await page.getByTestId('ai-template-name').fill(name)
  await page.getByTestId('ai-template-prompt').fill('be concise')
  await page.locator('.ant-modal-footer .ant-btn-primary').click()

  const list = page.getByTestId('ai-template-list')
  await expect(list.getByText(name)).toBeVisible({ timeout: 10_000 })

  const row = list.getByText(name).locator('xpath=ancestor::li')
  await row.getByRole('button', { name: /删\s*除/ }).click()
  await page.locator('.ant-popconfirm .ant-btn-primary').click()
  await expect(list.getByText(name)).toHaveCount(0, { timeout: 10_000 })
})

test('AI 对话：SSE 增量在浏览器解析并渲染', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const headers = { authorization: `Bearer ${token}` }

  const created = await request.post('/api/v1/ai/sessions', {
    headers,
    data: { title: 'e2e-sse' },
  })
  const createdBody = (await created.json()) as { data: { id: string } }
  const id = createdBody.data.id
  const now = new Date().toISOString()

  await page.route(`**/api/v1/ai/sessions/${id}/messages`, async (route) => {
    await route.fulfill({
      status: 200,
      headers: { 'content-type': 'text/event-stream' },
      body: [
        'event: reasoning\ndata: {"text":"思考中"}\n\n',
        'event: delta\ndata: {"text":"he"}\n\n',
        'event: delta\ndata: {"text":"llo"}\n\n',
        'event: done\ndata: {"message_seq":2,"duration_ms":5,"tool_calls":0}\n\n',
      ].join(''),
    })
  })
  await page.route(`**/api/v1/ai/sessions/${id}`, async (route) => {
    if (route.request().method() !== 'GET') {
      await route.continue()
      return
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        code: 0,
        message: 'ok',
        data: {
          id,
          title: 'e2e-sse',
          context: {},
          created_at: now,
          updated_at: now,
          messages: [
            { seq: 1, role: 'user', content: 'hi', created_at: now },
            { seq: 2, role: 'assistant', content: 'hello', created_at: now },
          ],
          tool_calls: [],
        },
      }),
    })
  })

  try {
    await uiLogin(page)
    await page.goto('/ai')
    await page.getByTestId('ai-session-list').getByText('e2e-sse').click()
    await page.getByTestId('ai-input').fill('hi')
    await page.getByTestId('ai-send').click()
    await expect(page.getByTestId('ai-messages').getByText('hello')).toBeVisible({
      timeout: 10_000,
    })
    const reasoning = page.getByTestId('ai-reasoning')
    await expect(reasoning).toBeVisible()
    await expect(reasoning).toContainText('思考中')
  } finally {
    await request.delete(`/api/v1/ai/sessions/${id}`, { headers })
  }
})

test('AI 写工具：必须经危险确认后才携带审批字段', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const headers = { authorization: `Bearer ${token}` }
  const created = await request.post('/api/v1/ai/sessions', {
    headers,
    data: { title: 'e2e-write' },
  })
  const body = (await created.json()) as { data: { id: string } }
  const id = body.data.id
  const now = new Date().toISOString()
  const sent: Array<Record<string, unknown>> = []

  await page.route(`**/api/v1/ai/sessions/${id}/messages`, async (route) => {
    sent.push(route.request().postDataJSON() as Record<string, unknown>)
    await route.fulfill({
      status: 200,
      headers: { 'content-type': 'text/event-stream' },
      body: 'event: done\ndata: {"message_seq":2,"duration_ms":1,"tool_calls":0}\n\n',
    })
  })
  await page.route(`**/api/v1/ai/sessions/${id}`, async (route) => {
    if (route.request().method() !== 'GET') {
      await route.continue()
      return
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        code: 0,
        message: 'ok',
        data: {
          id,
          title: 'e2e-write',
          context: {},
          created_at: now,
          updated_at: now,
          messages: [],
          tool_calls: [],
        },
      }),
    })
  })

  try {
    await uiLogin(page)
    await page.goto('/ai')
    await page.getByTestId('ai-session-list').getByText('e2e-write').click()
    await page.getByTestId('ai-allow-write-tools').click()
    await page.getByTestId('ai-input').fill('update something')
    await page.getByTestId('ai-send').click()

    const confirm = page.locator('.ant-modal-confirm')
    await expect(confirm).toBeVisible({ timeout: 10_000 })
    await confirm.locator('.ant-modal-confirm-btns .ant-btn', { hasNotText: '确认执行' }).first().click()
    await expect.poll(() => sent.length).toBe(0)

    await page.getByTestId('ai-send').click()
    await expect(confirm).toBeVisible({ timeout: 10_000 })
    await confirm.locator('.ant-modal-confirm-btns .ant-btn-dangerous').click()
    await expect.poll(() => sent.length).toBe(1)
    expect(sent[0].approve_write_tools).toBe(true)
  } finally {
    await request.delete(`/api/v1/ai/sessions/${id}`, { headers })
  }
})

test('AI 会话：上下文数据源失效时给出提示', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, 'admin 登录必须成功').toBeTruthy()
  const headers = { authorization: `Bearer ${token}` }

  const dir = mkdtempSync(join(tmpdir(), 'dai-stale-'))
  const file = join(dir, 'stale.db')
  const db = new DatabaseSync(file)
  db.exec('CREATE TABLE t (id INTEGER PRIMARY KEY)')
  db.close()
  const dsId = uniqueId('e2e-stale-ds')
  const status = await createDatasource(request, token!, {
    id: dsId,
    name: dsId,
    db_type: 'sqlite',
    database: file,
    credential_ref: { type: 'env', var: 'E2E_UNUSED' },
    readonly: true,
  })
  expect(status, '创建 SQLite 数据源').toBe(200)

  const created = await request.post('/api/v1/ai/sessions', {
    headers,
    data: { title: 'e2e-stale', context: { datasource_ids: [dsId] } },
  })
  const createdBody = (await created.json()) as { data: { id: string } }
  const sessionId = createdBody.data.id
  await deleteDatasource(request, token!, dsId)

  try {
    await uiLogin(page)
    await page.goto('/ai')
    await page.getByTestId('ai-session-list').getByText('e2e-stale').click()
    const alert = page.getByTestId('ai-context-stale')
    await expect(alert).toBeVisible({ timeout: 10_000 })
    await expect(alert).toContainText(dsId)
  } finally {
    await request.delete(`/api/v1/ai/sessions/${sessionId}`, { headers })
    rmSync(dir, { recursive: true, force: true })
  }
})
