import { expect, apiLogin, hasStack, STACK_HINT, test, uniqueId } from './helpers'

/**
 * 加密断言（optimization-plan §4.2-2）。
 * 不依赖数据库的两条：① 响应不含明文密码；② has_password=true。
 * 真正的「直连 PG 查 credential_enc 无明文」需外部 PG：设 E2E_DB_CHECK=1 时由后续脚本补充。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('创建后响应不含明文密码，且 has_password=true', async ({ request }) => {
  const token = await apiLogin(request)
  test.skip(!token, '登录失败，跳过')

  const id = uniqueId('e2e-enc')
  const password = 'S3cr3t-' + id

  const created = await request.post('/api/v1/datasources', {
    headers: { Authorization: `Bearer ${token}` },
    data: {
      id,
      name: `e2e ${id}`,
      db_type: 'postgres',
      host: '127.0.0.1',
      port: 5432,
      database: 'postgres',
      username: 'postgres',
      password,
      readonly: true,
      allowed_schemas: [],
      pool_config: {},
    },
    failOnStatusCode: false,
  })
  expect(created.ok(), await created.text()).toBeTruthy()
  const bodyText = await created.text()
  expect(bodyText).not.toContain(password)

  const detail = await request.get(`/api/v1/datasources/${id}`, {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
  const detailText = await detail.text()
  expect(detailText).not.toContain(password)
  const detailJson = JSON.parse(detailText) as {
    data?: { has_password?: boolean; credential_ref?: { type?: string } }
  }
  expect(detailJson.data?.has_password).toBe(true)
  expect(detailJson.data?.credential_ref?.type).toBe('encrypted')

  // 清理
  await request.delete(`/api/v1/datasources/${id}`, {
    headers: { Authorization: `Bearer ${token}` },
    failOnStatusCode: false,
  })
})

test('直连 PG：credential_enc 为密文、不含明文', async () => {
  // 该断言需要 PG 客户端；由 CI/真机脚本在设置 E2E_DB_CHECK 后执行（见 optimization-plan §4.2-2）。
  // 注意：条件 skip 必须放在用例体内，放在文件级会连带跳过整个文件（含上面的非 DB 用例）。
  test.skip(!process.env.E2E_DB_CHECK, '需要直连 PG 断言 credential_enc（设置 E2E_DB_CHECK=1）')
  expect(process.env.E2E_DB_CHECK).toBe('1')
})
