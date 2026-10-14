import { expect, hasStack, STACK_HINT, test } from './helpers'

/** 端口可达（optimization-plan §4.2-6）：health / MCP(3001) / metrics(15020)。 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('管理 API /api/v1/health → 200 且 code=0', async ({ request }) => {
  const res = await request.get('/api/v1/health')
  expect(res.ok()).toBeTruthy()
  const body = (await res.json()) as { code?: number; data?: { status?: string } }
  expect(body.code).toBe(0)
  expect(body.data?.status).toBe('ok')
})

test('MCP 3001 监听可达：无 token → 401', async ({ request }) => {
  const res = await request.post('/mcp', {
    headers: { 'Content-Type': 'application/json' },
    data: { jsonrpc: '2.0', id: 1, method: 'server/discover', params: {} },
    failOnStatusCode: false,
  })
  expect(res.status()).toBe(401)
})

test.skip(!process.env.E2E_METRICS, '设置 E2E_METRICS=1 以断言 /metrics（15020）')
test('/metrics(15020) 含 platform_ 指标', async ({ request }) => {
  const url = process.env.E2E_METRICS_URL ?? 'http://127.0.0.1:15020/metrics'
  const res = await request.get(url, { failOnStatusCode: false })
  expect(res.ok()).toBeTruthy()
  expect(await res.text()).toContain('platform_')
})
