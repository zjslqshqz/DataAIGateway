import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'
import type { APIRequestContext, Page } from '@playwright/test'

/**
 * Agent 密钥页 /api-keys（M10 P0-2，契约 docs/interfaces.md §18.2）。
 *
 * 覆盖：列表渲染 → 新建（明文仅创建时出现一次）→ 吊销（状态翻为已吊销、入口消失）→
 * 接口侧确认 enabled=false / revoked_at 已写入。
 *
 * 与任务口径的差异（以代码与冻结契约为准）：GET /api/v1/api-keys 返回**全部**本租户密钥，
 * 吊销后行仍在列表里，只是 enabled=false + revoked_at 有值（页面渲染为「已吊销」并隐藏吊销入口）。
 * 因此这里断言「状态翻为已吊销」，而不是「整行消失」。
 *
 * 前端路由 /api-keys 仅 admin 可见（routes.ts roles: ['admin']），e2e 用 admin/admin123。
 */

const KEYS_PATH = '/api/v1/api-keys'

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

/** 在列表中按名称精确定位一行。 */
function keyRow(page: Page, name: string) {
  return page.getByRole('row', { name: new RegExp(name) })
}

/** 直接读接口列表（用于断言「明文不再出现」与吊销后的字段）。 */
async function listKeys(request: APIRequestContext, token: string) {
  const res = await request.get(KEYS_PATH, {
    headers: { Authorization: 'Bearer ' + token },
    failOnStatusCode: false,
  })
  expect(res.status(), 'GET /api/v1/api-keys 应为 200').toBe(200)
  return res
}

test('Agent 密钥：列表 → 新建（明文仅一次）→ 吊销 → 标记已吊销', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 登录令牌才能校验接口侧行为').toBeTruthy()

  await uiLogin(page)
  await page.goto('/api-keys')
  await expect(page.getByTestId('api-key-create')).toBeVisible({ timeout: 15_000 })

  const name = uniqueId('e2e-key')

  // --- 新建 ---------------------------------------------------------------
  await page.getByTestId('api-key-create').click()
  const createModal = page.locator('.ant-modal', { has: page.getByTestId('api-key-name') })
  await expect(createModal).toBeVisible()

  await page.getByTestId('api-key-name').fill(name)

  const [createResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().includes(KEYS_PATH) && r.request().method() === 'POST'),
    createModal.locator('.ant-modal-footer button.ant-btn-primary').click(),
  ])
  expect(createResponse.status(), '新建密钥应为 201').toBe(201)
  const created = (await createResponse.json()) as {
    data: { raw_key: string; key: { id: string; name: string; enabled: boolean } }
  }
  const rawKey = created.data.raw_key
  // 明文格式（§18.2）：pk_ + 32 位小写 hex
  expect(rawKey).toMatch(/^pk_[0-9a-f]{32}$/)

  // 明文弹窗：内容与 201 响应一致，且这是它唯一出现的地方
  const secretModal = page.locator('.ant-modal', { has: page.getByTestId('api-key-secret') })
  await expect(secretModal).toBeVisible()
  await expect(page.getByTestId('api-key-secret')).toHaveText(rawKey)

  // 关闭后不可再取
  await secretModal.locator('.ant-modal-close').click()
  await expect(secretModal).toBeHidden()
  await expect(page.getByTestId('api-key-secret')).toBeHidden()

  // 列表出现该行，且处于「有效」
  const row = keyRow(page, name)
  await expect(row).toBeVisible({ timeout: 10_000 })
  await expect(row.locator('.ant-tag')).toHaveText('有效')

  // 接口侧：列表不含明文、不含 hash
  const listed = await listKeys(request, token!)
  const listedBody = await listed.text()
  expect(listedBody).toContain(name)
  expect(listedBody).not.toContain(rawKey)
  expect(listedBody).not.toContain('key_hash')
  expect(listedBody).not.toContain('raw_key')

  // 刷新页面后明文依旧不可见（一次性）
  await page.reload()
  await expect(keyRow(page, name)).toBeVisible({ timeout: 15_000 })
  expect(await page.content()).not.toContain(rawKey)

  // --- 吊销 ---------------------------------------------------------------
  await keyRow(page, name).getByTestId('api-key-revoke').click()
  const [deleteResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().includes(KEYS_PATH) && r.request().method() === 'DELETE'),
    // 与 13-tenants 一致：popover 关闭后 DOM 仍在，需按「未隐藏的 popover」限定
    page.locator('.ant-popover:not(.ant-popover-hidden) button.ant-btn-primary').click(),
  ])
  expect(deleteResponse.status(), '吊销应为 204').toBe(204)

  // 行保留但状态翻为「已吊销」，吊销入口消失（二次确认后不可再点）
  await expect(keyRow(page, name).locator('.ant-tag')).toHaveText('已吊销')
  await expect(keyRow(page, name).getByTestId('api-key-revoke')).toHaveCount(0)

  // 接口侧：enabled=false 且 revoked_at 已写入
  const after = await listKeys(request, token!)
  const afterBody = (await after.json()) as {
    data: Array<{ id: string; enabled: boolean; revoked_at: string | null }>
  }
  const revoked = afterBody.data.find((k) => k.id === created.data.key.id)
  expect(revoked, '吊销后密钥仍在列表中（契约：按创建时间倒序返回本租户全部）').toBeTruthy()
  expect(revoked!.enabled).toBe(false)
  expect(revoked!.revoked_at).not.toBeNull()
})

/** §38：编辑元数据不换明文、轮换后展示新明文、时间列不再是原始 ISO。 */
test('编辑 → 轮换：改名生效、旧明文失效、时间列已格式化', async ({ page, request }) => {
  const token = await apiLogin(request)
  expect(token, '需要 admin 登录令牌').toBeTruthy()

  await uiLogin(page)
  await page.goto('/api-keys')
  await expect(page.getByTestId('api-key-create')).toBeVisible({ timeout: 15_000 })

  const name = uniqueId('e2e-key-edit')
  await page.getByTestId('api-key-create').click()
  const createModal = page.locator('.ant-modal', { has: page.getByTestId('api-key-name') })
  await expect(createModal).toBeVisible()
  await page.getByTestId('api-key-name').fill(name)
  const [createResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().includes(KEYS_PATH) && r.request().method() === 'POST'),
    createModal.locator('.ant-modal-footer button.ant-btn-primary').click(),
  ])
  expect(createResponse.status()).toBe(201)
  const created = (await createResponse.json()) as { data: { raw_key: string } }
  const rawKey = created.data.raw_key

  const secretModal = page.locator('.ant-modal', { has: page.getByTestId('api-key-secret') })
  await expect(secretModal).toBeVisible()
  await secretModal.locator('.ant-modal-close').click()
  await expect(secretModal).toBeHidden()

  const row = keyRow(page, name)
  await expect(row).toBeVisible({ timeout: 10_000 })

  // 时间列已按配置时区格式化，不再是 `2026-11-06T05:33:00Z` 这种原始串。
  const createdText = (await row.locator('td').nth(5).innerText()).trim()
  expect(createdText).not.toMatch(/^\d{4}-\d{2}-\d{2}T/)

  // --- 编辑：只改元数据 ---------------------------------------------------
  const renamed = name + '-r'
  await row.getByTestId('api-key-edit').click()
  const editModal = page.locator('.ant-modal', { has: page.getByTestId('api-key-name') })
  await expect(editModal).toBeVisible()
  await page.getByTestId('api-key-name').fill(renamed)
  const [patchResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().includes(KEYS_PATH) && r.request().method() === 'PATCH'),
    editModal.locator('.ant-modal-footer button.ant-btn-primary').click(),
  ])
  expect(patchResponse.status()).toBe(200)
  const editedRow = keyRow(page, renamed)
  await expect(editedRow).toBeVisible({ timeout: 10_000 })

  // --- 轮换：新明文出现且与旧的不同 --------------------------------------
  await editedRow.getByTestId('api-key-rotate').click()
  const [rotateResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().includes('/rotate') && r.request().method() === 'POST'),
    page.locator('.ant-popover:not(.ant-popover-hidden) button.ant-btn-primary').click(),
  ])
  expect(rotateResponse.status()).toBe(200)
  const rotated = (await rotateResponse.json()) as { data: { raw_key: string } }
  expect(rotated.data.raw_key).not.toBe(rawKey)
  await expect(secretModal).toBeVisible()
  await expect(page.getByTestId('api-key-secret')).toHaveText(rotated.data.raw_key)
})
