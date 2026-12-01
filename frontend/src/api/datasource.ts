import { request } from './request'
import type { PageResult } from '@/types/api'
import type {
  DataSource,
  DataSourcePayload,
  DataSourceStatus,
  DataSourceType,
  TestConnectionResult,
} from '@/types/datasource'
import type { DataSourceSchema, DataSourceTableCatalog } from '@/types/sql'

/** 见 docs/interfaces.md §2 / §2.1：datasources 为分页列表，支持白名单排序 */
export interface DataSourceQuery {
  type?: DataSourceType
  status?: DataSourceStatus
  keyword?: string
  /** 逗号分隔，AND 语义（§36.2）。 */
  tags?: string
  page?: number
  page_size?: number
  sort_by?: string
  order?: 'asc' | 'desc'
}

export function list(params?: DataSourceQuery) {
  return request<PageResult<DataSource>>({ url: '/datasources', method: 'get', params })
}

export function getDetail(id: string) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'get' })
}

export function create(data: DataSourcePayload) {
  return request<DataSource>({ url: '/datasources', method: 'post', data })
}

export function update(id: string, data: DataSourcePayload) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'put', data })
}

// Issue #359: deployments behind proxies that reject DELETE use the POST
// alias, which has identical semantics. The DELETE route stays for API users.
export function remove(id: string) {
  return request<void>({ url: `/datasources/${id}/delete`, method: 'post' })
}

export function testConnection(id: string) {
  return request<TestConnectionResult>({ url: `/datasources/${id}/test`, method: 'post' })
}

/**
 * 建源前用「当前表单明文」测试连接，不落库、无副作用（optimization-plan §1.3 / BE-10 新增端点）。
 * body 同 create；200 即使连不上，前端读 data.status 展示原因。
 */
export function testConnectionPayload(data: DataSourcePayload) {
  return request<TestConnectionResult>({ url: '/datasources/test', method: 'post', data })
}

export function setStatus(id: string, status: DataSourceStatus) {
  return request<DataSource>({ url: `/datasources/${id}`, method: 'patch', data: { status } })
}

/**
 * 数据源 schema 元数据（`docs/interfaces.md §52`）：只用于编辑器补全，
 * 返回表名与列名/类型，不含行数据。服务端缓存 300s。
 */
export function getSchema(
  id: string,
  params: { schema?: string; cursor?: string; limit?: number; tables?: string } = {},
) {
  return request<DataSourceSchema>({ url: `/datasources/${id}/schema`, method: 'get', params })
}

/** 所有 schema 的表名（§53），不含列；用于编辑器表名补全。 */
export function getTables(id: string) {
  return request<DataSourceTableCatalog>({ url: `/datasources/${id}/tables`, method: 'get' })
}
