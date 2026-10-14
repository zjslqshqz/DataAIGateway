import { request } from './request'
import type { AuditLog } from '@/types/audit'
import type { PageResult } from '@/types/api'

/** 见 docs/interfaces.md §2：审计列表用 from/to/tool/status + page/page_size */
export interface AuditQuery {
  from?: string
  to?: string
  tool?: string
  status?: string
  page?: number
  page_size?: number
}

export function query(params: AuditQuery) {
  return request<PageResult<AuditLog>>({ url: '/audit/logs', method: 'get', params })
}

export function exportLogs(params: AuditQuery) {
  return request<Blob>({ url: '/audit/logs/export', method: 'get', params, responseType: 'blob' })
}
