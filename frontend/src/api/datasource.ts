import { request } from './request'
import type { PageResult } from '@/types/api'
import type {
  DataSource,
  DataSourceStatus,
  DataSourceType,
  TestConnectionResult,
} from '@/types/datasource'

/** 见 docs/interfaces.md §2：datasources 为分页列表 */
export interface DataSourceQuery {
  type?: DataSourceType
  status?: DataSourceStatus
  keyword?: string
  page?: number
  page_size?: number
}

export function list(params?: DataSourceQuery) {
  return request<PageResult<DataSource>>({ url: '/datasources', method: 'get', params })
}

export function getDetail(id: string) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'get' })
}

export function create(data: Partial<DataSource>) {
  return request<DataSource>({ url: '/datasources', method: 'post', data })
}

export function update(id: string, data: Partial<DataSource>) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'put', data })
}

export function remove(id: string) {
  return request<void>({ url: `/datasources/${id}`, method: 'delete' })
}

export function testConnection(id: string) {
  return request<TestConnectionResult>({ url: `/datasources/${id}/test`, method: 'post' })
}

export function setStatus(id: string, status: DataSourceStatus) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'patch', data: { status } })
}
