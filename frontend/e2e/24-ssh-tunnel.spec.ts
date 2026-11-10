import { expect, apiLogin, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * §46 SSH 隧道（前端往返）：表单启用隧道 → 保存 → 用 API 断言落库形状与脱敏。
 * 隧道本身能否连上由后端真机用例覆盖，这里只验 UI 到 wire 的映射。
 */
test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('SSH 隧道：启用 → 填写 → 保存，非密字段回读、密钥不回显', async ({ page, request }) => {
  const id = uniqueId('e2e-ssh')
  await uiLogin(page)
  await page.goto('/datasource')
  await page.getByTestId('ds-create').click()

  await page.getByTestId('ds-id').fill(id)
  await page.getByTestId('ds-name').fill(`e2e ${id}`)
  await page.getByTestId('ds-host').fill('pg.internal')
  await page.getByTestId('ds-port').fill('5432')
  await page.getByTestId('ds-database').fill('postgres')
  await page.getByTestId('ds-username').fill('postgres')
  await page.getByTestId('ds-password').fill('postgres')

  await page.getByTestId('ds-ssh-enabled').click()
  await page.getByTestId('ds-ssh-host').fill('bastion.example.com')
  await page.getByTestId('ds-ssh-port').fill('22')
  await page.getByTestId('ds-ssh-user').fill('gateway')
  await page.getByTestId('ds-ssh-host-key').fill('SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho')
  await page.getByTestId('ds-ssh-password').fill('ssh-pass')

  await page.getByTestId('ds-save').click()
  await expect(page.getByText(id, { exact: false }).first()).toBeVisible({ timeout: 15_000 })

  const token = await apiLogin(request)
  expect(token, 'login must succeed').toBeTruthy()
  const res = await request.get(`/api/v1/datasources/${id}`, {
    headers: { authorization: `Bearer ${token}` },
  })
  expect(res.ok()).toBeTruthy()
  const body = await res.json()
  expect(body.data.ssh_tunnel.host).toBe('bastion.example.com')
  expect(body.data.ssh_tunnel.auth).toBe('password')
  expect(body.data.has_ssh_secret).toBe(true)

  const text = JSON.stringify(body)
  for (const forbidden of ['ssh_password', 'ssh_private_key', 'ciphertext', 'nonce']) {
    expect(text, `response must not leak ${forbidden}`).not.toContain(forbidden)
  }
})
