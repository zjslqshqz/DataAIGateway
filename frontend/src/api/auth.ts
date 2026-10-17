import { request } from './request'
import type { Role, UserInfo } from '@/types/user'

export interface LoginParams {
  username: string
  password: string
  /** 目标租户（docs/interfaces.md §4.1）；省略 / 空 = default 租户（向后兼容） */
  tenant?: string
}

/** 见 docs/interfaces.md §4 */
export interface LoginResult {
  token: string
  role: Role
  tenant_id: string
  expires_at: number
}

export function login(data: LoginParams) {
  return request<LoginResult>({ url: '/auth/login', method: 'post', data })
}

/** 见 docs/interfaces.md §5.2：token 会话刷新时拉取当前用户 */
export function getUserInfo() {
  return request<UserInfo>({ url: '/auth/userinfo', method: 'get' })
}
