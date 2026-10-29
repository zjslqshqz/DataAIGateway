import { request } from './request'

/** §30 支持访问：限时只读跨租户窗口。 */
export interface SupportSession {
  id: string
  target_tenant: string
  reason: string
  expires_at: string
  ttl_secs: number
}

export interface OpenSupportSessionBody {
  tenant_id: string
  reason: string
  ttl_secs?: number
}

export function open(body: OpenSupportSessionBody) {
  return request<SupportSession>({ url: '/platform/support-sessions', method: 'post', data: body })
}

/** 本人仍有效的窗口（刷新后恢复横幅）。 */
export function list() {
  return request<SupportSession[]>({ url: '/platform/support-sessions', method: 'get' })
}

/** 结束窗口；调用方**不要**带支持会话头（`supportHeaderApplicable` 已排除该路径）。 */
export function close(id: string) {
  return request<void>({
    url: `/platform/support-sessions/${id}`,
    method: 'delete',
  })
}
