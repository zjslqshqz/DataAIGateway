import { request } from './request'
import type { AuditLog } from '@/types/audit'
import type { PageResult } from '@/types/api'

/** 见 docs/interfaces.md §2 / §2.1：审计列表用 from/to/tool/status + 分页 + 白名单排序 */
export interface AuditQuery {
  from?: string
  to?: string
  tool?: string
  status?: string
  /** 精确匹配数据源 id（§19.4 #4）。 */
  datasource_id?: string
  page?: number
  page_size?: number
  sort_by?: string
  order?: 'asc' | 'desc'
}

export function query(params: AuditQuery) {
  return request<PageResult<AuditLog>>({ url: '/audit/logs', method: 'get', params })
}

export function exportLogs(params: AuditQuery) {
  return request<Blob>({ url: '/audit/logs/export', method: 'get', params, responseType: 'blob' })
}
