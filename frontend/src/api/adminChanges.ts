import { request } from './request'
import type { PageResult } from '@/types/api'
import type { AdminChange } from '@/types/adminChange'

/** 见 docs/interfaces.md §22.3：action 精确筛选 + 分页 */
export interface AdminChangeQuery {
  action?: string
  page?: number
  page_size?: number
}

export function list(params: AdminChangeQuery) {
  return request<PageResult<AdminChange>>({ url: '/admin-changes', method: 'get', params })
}

export function rollback(id: number) {
  return request<{ rolled_back: number }>({
    url: `/admin-changes/${id}/rollback`,
    method: 'post',
  })
}
