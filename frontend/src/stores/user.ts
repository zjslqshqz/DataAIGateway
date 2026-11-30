import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import * as authApi from '@/api/auth'
import { getToken, removeToken, setToken } from '@/utils/auth'
import type { LoginParams } from '@/api/auth'
import type { Role, UserInfo } from '@/types/user'

const USER_KEY = 'platform_user'

/** RBAC 权限矩阵（见规格书 BE-08） */
const ROLE_PERMISSIONS: Record<Role, string[]> = {
  admin: ['datasource:read', 'datasource:write', 'tool:call', 'audit:read', 'settings:write'],
  operator: ['datasource:read', 'datasource:write', 'tool:call', 'audit:read'],
  viewer: ['datasource:read', 'tool:call'],
}

function rolesToPermissions(roles: Role[]): string[] {
  const set = new Set<string>()
  for (const r of roles) {
    for (const p of ROLE_PERMISSIONS[r] ?? []) set.add(p)
  }
  return [...set]
}

function loadUser(): UserInfo | null {
  try {
    return JSON.parse(localStorage.getItem(USER_KEY) || 'null') as UserInfo | null
  } catch {
    return null
  }
}

export const useUserStore = defineStore('user', () => {
  const token = ref<string>(getToken())
  const userInfo = ref<UserInfo | null>(loadUser())

  const roles = computed<Role[]>(() => (userInfo.value ? [userInfo.value.role] : []))
  const permissions = computed<string[]>(() => rolesToPermissions(roles.value))

  /** 登录结果：直接成功，或需要 TOTP 第二步（challenge 只留在调用方内存）。 */
  type LoginOutcome = { kind: 'session' } | { kind: 'totp_required'; challenge: string; expiresAt: number }

  async function doLogin(username: string, password: string, tenant?: string): Promise<LoginOutcome> {
    const params: LoginParams = { username, password }
    // 空串 / 纯空白 / undefined 都不进请求体，保持旧客户端形状（§4.1 向后兼容）
    const trimmedTenant = tenant?.trim()
    if (trimmedTenant) params.tenant = trimmedTenant
    const res = await authApi.login(params)
    if (res.totp_required) {
      return {
        kind: 'totp_required',
        challenge: res.challenge,
        expiresAt: res.challenge_expires_at,
      }
    }
    await applySession(res)
    return { kind: 'session' }
  }

  /** TOTP 第二步：成功后写入会话（§51）。 */
  async function completeTotp(challenge: string, code: string) {
    await applySession(await authApi.loginTotp({ challenge, code }))
  }

  async function applySession(res: authApi.LoginSession) {
    token.value = res.token
    setToken(res.token)
    await fetchUserInfo()
  }

  async function fetchUserInfo() {
    userInfo.value = await authApi.getUserInfo()
    localStorage.setItem(USER_KEY, JSON.stringify(userInfo.value))
    return userInfo.value
  }

  function logout() {
    token.value = ''
    userInfo.value = null
    removeToken()
    localStorage.removeItem(USER_KEY)
  }

  function hasPermission(code: string): boolean {
    return permissions.value.includes(code)
  }

  return {
    token,
    userInfo,
    roles,
    permissions,
    doLogin,
    completeTotp,
    fetchUserInfo,
    logout,
    hasPermission,
  }
})
