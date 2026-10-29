import { ref } from 'vue'

/**
 * §30 支持访问窗口（时间盒、只读、可秒级吊销）。
 *
 * 会话只存在于服务端：客户端只保存 id 与展示用的目标租户 / 到期时间，并在每个
 * 请求上带 `X-Support-Session`。刷新后用 `GET /platform/support-sessions` 恢复。
 */
export interface SupportSessionState {
  id: string
  targetTenant: string
  expiresAt: string
}

const KEY = 'platform_support_session'

export const supportSession = ref<SupportSessionState | null>(read())

function read(): SupportSessionState | null {
  try {
    const raw = sessionStorage.getItem(KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as SupportSessionState
    if (!parsed?.id || !parsed?.expiresAt) return null
    if (Date.parse(parsed.expiresAt) <= Date.now()) return null
    return parsed
  } catch {
    return null
  }
}

export function saveSupportSession(next: SupportSessionState) {
  supportSession.value = next
  sessionStorage.setItem(KEY, JSON.stringify(next))
}

export function clearSupportSession() {
  supportSession.value = null
  sessionStorage.removeItem(KEY)
}

/** 剩余毫秒（会话不存在或已过期 ⇒ 0）。 */
export function remainingMs(): number {
  const session = supportSession.value
  if (!session) return 0
  return Math.max(0, Date.parse(session.expiresAt) - Date.now())
}

/**
 * 该请求是否应带上支持会话头。
 *
 * `/auth/*` 与 `/platform/*` 一律不带：前者要拿「我」的身份，后者是开窗/关窗本身，
 * 带上就会被换成目标租户（§30.3 的「窗口里不能再开窗」也依赖这一点）。
 */
export function supportHeaderApplicable(url: string | undefined): boolean {
  if (!supportSession.value || !url) return false
  return !(url.startsWith('/auth') || url.startsWith('/platform'))
}
