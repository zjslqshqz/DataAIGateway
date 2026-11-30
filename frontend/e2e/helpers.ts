import { expect, test as base, type APIRequestContext, type Locator, type Page } from '@playwright/test'

export const TEST_USER = process.env.E2E_USER ?? 'admin'
export const TEST_PASSWORD = process.env.E2E_PASSWORD ?? 'admin123'
export const VIEWER_USER = process.env.E2E_VIEWER_USER
export const VIEWER_PASSWORD = process.env.E2E_VIEWER_PASSWORD

export const test = base
export { expect }

/** 管理 API health 探针；后端未起时返回 false（用例据此 skip，避免裸前端环境整体报红）。 */
export async function hasStack(request: APIRequestContext): Promise<boolean> {
  try {
    const res = await request.get('/api/v1/health', { failOnStatusCode: false })
    return res.ok()
  } catch {
    return false
  }
}

export const STACK_HINT = '后端未就绪（需 3000/3001/15020）；见 optimization-plan §4.1'

/**
 * 列表页稳定等待：轮询直到出现条目或超时。
 *
 * 多 worker 并行时后端响应可能慢于固定 sleep，会让「依赖已注册数据源」的用例误 skip；
 * 用轮询替代 sleep，既快又不在高负载下丢覆盖。
 */
export async function hasAny(locator: Locator, timeout = 10_000): Promise<boolean> {
  try {
    await expect.poll(() => locator.count(), { timeout, intervals: [200, 500, 1000] }).toBeGreaterThan(0)
    return true
  } catch {
    return false
  }
}

/** 直接调 API 登录，返回 JWT（用于造数/断言）。 */
export async function apiLogin(
  request: APIRequestContext,
  user = TEST_USER,
  password = TEST_PASSWORD,
): Promise<string | null> {
  try {
    const res = await request.post('/api/v1/auth/login', {
      data: { username: user, password },
      failOnStatusCode: false,
    })
    if (!res.ok()) return null
    const body = (await res.json()) as { data?: { token?: string } }
    return body?.data?.token ?? null
  } catch {
    return null
  }
}

/** UI 登录（登录页字段带 data-testid）。 */
export async function uiLogin(page: Page, user = TEST_USER, password = TEST_PASSWORD) {
  await page.goto('/login')
  await page.getByTestId('login-username').fill(user)
  await page.getByTestId('login-password').fill(password)
  await page.getByTestId('login-submit').click()
  await expect(page).toHaveURL(/\/dashboard/)
}

/** 覆盖 CodeMirror SQL 编辑器的内容（P1 起不再有原生 textarea）。 */
export async function fillSqlEditor(page: Page, sql: string) {
  const content = page.getByTestId('sql-editor').locator('.cm-content')
  await content.click()
  await page.keyboard.press('ControlOrMeta+A')
  await page.keyboard.insertText(sql)
}

/** 找一个 `<ds>_<suffix>` 限定工具名；用于 `?tool=` 深链直达调用面板。 */
export async function findToolName(request: APIRequestContext, suffix: string): Promise<string | undefined> {
  const token = await apiLogin(request)
  if (!token) return undefined
  const res = await request.get('/api/v1/mcp/tools', {
    headers: { authorization: `Bearer ${token}` },
  })
  if (!res.ok()) return undefined
  const body = (await res.json()) as { data?: { name: string }[] }
  return (body.data ?? []).find((tool) => tool.name.endsWith(`_${suffix}`))?.name
}

/** 用 admin token 创建数据源；返回 HTTP 状态。 */
export async function createDatasource(
  request: APIRequestContext,
  token: string,
  datasource: Record<string, unknown>,
): Promise<number> {
  const res = await request.post('/api/v1/datasources', {
    headers: { authorization: `Bearer ${token}` },
    data: datasource,
    failOnStatusCode: false,
  })
  return res.status()
}

/** 删除数据源（e2e 清理用）；不存在时忽略。 */
export async function deleteDatasource(request: APIRequestContext, token: string, id: string) {
  await request.delete(`/api/v1/datasources/${encodeURIComponent(id)}`, {
    headers: { authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
}

/** 打开指定限定工具的调用面板。 */
export async function openTool(page: Page, toolName: string) {
  await page.goto(`/mcp-tools?tool=${encodeURIComponent(toolName)}`)
  await expect(page.getByTestId('sql-editor')).toBeVisible()
}

let seq = 0
/** e2e 专用唯一 id，避免与既有数据源冲突。 */
export function uniqueId(prefix = 'e2e'): string {
  seq += 1
  return `${prefix}-${Date.now().toString(36)}-${seq}`
}
