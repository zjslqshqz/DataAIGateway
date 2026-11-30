import { createHmac } from 'node:crypto'
import type { APIRequestContext, Page } from '@playwright/test'
import { apiLogin, expect, hasStack, STACK_HINT, test, uiLogin, uniqueId } from './helpers'

/**
 * §51 TOTP 两步验证：自助开启 → 二次登录必须输入动态码 → 管理员重置后免码。
 * 动态码在 Node 侧按 RFC 6238 自算，无需额外依赖。
 */

function base32Decode(input: string): Buffer {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  let bits = 0
  let value = 0
  const out: number[] = []
  for (const ch of input.toUpperCase().replace(/[^A-Z2-7]/g, '')) {
    value = (value << 5) | alphabet.indexOf(ch)
    bits += 5
    if (bits >= 8) {
      out.push((value >>> (bits - 8)) & 0xff)
      bits -= 8
    }
  }
  return Buffer.from(out)
}

function totp(secret: string, at = Date.now()): string {
  const step = Math.floor(at / 1000 / 30)
  const counter = Buffer.alloc(8)
  counter.writeUInt32BE(Math.floor(step / 2 ** 32), 0)
  counter.writeUInt32BE(step >>> 0, 4)
  const digest = createHmac('sha1', base32Decode(secret)).update(counter).digest()
  const offset = digest[digest.length - 1] & 0x0f
  const code =
    (((digest[offset] & 0x7f) << 24) |
      (digest[offset + 1] << 16) |
      (digest[offset + 2] << 8) |
      digest[offset + 3]) %
    1_000_000
  return code.toString().padStart(6, '0')
}

async function createUser(request: APIRequestContext, token: string, username: string) {
  const res = await request.post('/api/v1/users', {
    headers: { authorization: `Bearer ${token}` },
    data: { username, password: 'e2e-pass-123', role: 'viewer' },
  })
  expect(res.ok(), '创建 e2e 用户').toBeTruthy()
  const body = (await res.json()) as { data?: { id: string } }
  return body.data?.id ?? ''
}

async function openSecurity(page: Page) {
  await page.locator('.user').hover()
  await page.getByTestId('user-security').click()
}

async function passwordLogin(page: Page, username: string) {
  await page.getByTestId('login-username').fill(username)
  await page.getByTestId('login-password').fill('e2e-pass-123')
  await page.getByTestId('login-submit').click()
}

test.beforeEach(async ({ request }) => {
  test.skip(!(await hasStack(request)), STACK_HINT)
})

test('自助开启两步验证后登录需动态码，管理员重置后免码', async ({ page, request }) => {
  const username = uniqueId('e2e-totp')
  const adminToken = await apiLogin(request)
  expect(adminToken, 'admin 登录必须成功').toBeTruthy()
  const userId = await createUser(request, adminToken!, username)
  expect(userId).toBeTruthy()

  let secret = ''
  try {
    // 1) 首次登录（未开启）：直接进控制台。
    await uiLogin(page, username, 'e2e-pass-123')
    await openSecurity(page)
    await page.getByTestId('totp-setup-password').fill('e2e-pass-123')
    await page.getByTestId('totp-setup-submit').click()
    secret = (await page.getByTestId('totp-secret').innerText()).trim()
    expect(secret.length, 'setup 必须返回 Base32 密钥').toBeGreaterThan(15)
    await page.getByTestId('totp-activate-code').fill(totp(secret))
    await page.getByTestId('totp-activate-submit').click()
    await expect(page.getByRole('dialog').getByText('两步验证已开启', { exact: false })).toBeVisible()
    await page.locator('.ant-modal-close').click()
    await expect(page.locator('.ant-modal-wrap')).toBeHidden()

    // 2) 退出后重新登录：密码通过后出现第二步。
    await page.locator('.user').hover()
    await page.getByText('退出登录', { exact: true }).click()
    await expect(page).toHaveURL(/\/login/)
    await passwordLogin(page, username)
    await expect(page.getByTestId('login-totp-code')).toBeVisible()
    await page.getByTestId('login-totp-code').fill(totp(secret))
    await page.getByTestId('login-totp-submit').click()
    await expect(page).toHaveURL(/\/dashboard/)

    // 3) 管理员重置：清空绑定并吊销会话，下一次登录免码。
    const reset = await request.post(`/api/v1/users/${userId}/totp/reset`, {
      headers: { authorization: `Bearer ${adminToken}` },
    })
    expect(reset.status(), '管理员重置应 204').toBe(204)

    // 会话已被 reset 吊销，直接回登录页（避免后台 401 与退出点击竞态）。
    await page.goto('/login')
    await passwordLogin(page, username)
    await expect(page).toHaveURL(/\/dashboard/)
  } finally {
    if (userId) {
      await request.delete(`/api/v1/users/${userId}`, {
        headers: { authorization: `Bearer ${adminToken}` },
      })
    }
  }
})
