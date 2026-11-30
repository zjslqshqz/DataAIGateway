import { request } from './request'
import type { Role, UserInfo } from '@/types/user'

export interface LoginParams {
  username: string
  password: string
  /** 目标租户（docs/interfaces.md §4.1）；省略 / 空 = default 租户（向后兼容） */
  tenant?: string
}

/** 见 docs/interfaces.md §4：完整会话响应。 */
export interface LoginSession {
  totp_required: false
  token: string
  role: Role
  tenant_id: string
  expires_at: number
}

/** §4.1 / §51：密码通过但还需要 TOTP 第二步，无 token。 */
export interface LoginTotpRequired {
  totp_required: true
  challenge: string
  challenge_expires_at: number
}

export type LoginResult = LoginSession | LoginTotpRequired

export function login(data: LoginParams) {
  return request<LoginResult>({ url: '/auth/login', method: 'post', data })
}

/** 第二步：用 challenge + 6 位验证码换取会话（§51）。 */
export function loginTotp(data: { challenge: string; code: string }) {
  return request<LoginSession>({ url: '/auth/login/totp', method: 'post', data })
}

/** 见 docs/interfaces.md §5.2：token 会话刷新时拉取当前用户 */
export function getUserInfo() {
  return request<UserInfo>({ url: '/auth/userinfo', method: 'get' })
}

export interface TotpStatus {
  enabled: boolean
  pending: boolean
}

export interface TotpSetup {
  secret: string
  otpauth_url: string
  expires_at: number
}

export function getTotpStatus() {
  return request<TotpStatus>({ url: '/auth/totp/status', method: 'get' })
}

/** 需当前密码；已启用时后端返回 409。 */
export function setupTotp(password: string) {
  return request<TotpSetup>({ url: '/auth/totp/setup', method: 'post', data: { password } })
}

export function activateTotp(code: string) {
  return request<void>({ url: '/auth/totp/activate', method: 'post', data: { code } })
}

/** 关闭需同时提供密码与当前验证码（§51）。 */
export function disableTotp(password: string, code: string) {
  return request<void>({ url: '/auth/totp/disable', method: 'post', data: { password, code } })
}
