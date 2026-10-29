import { request } from './request'

/** 见 docs/interfaces.md §24：按天 / 工具 / 数据源聚合的本租户用量。 */
export interface UsageBucket {
  name: string
  calls: number
}

export interface UsageSummary {
  days: number
  from: string
  to: string
  total: number
  by_day: UsageBucket[]
  by_tool: UsageBucket[]
  by_datasource: UsageBucket[]
}

export function get(days: number) {
  return request<UsageSummary>({ url: '/usage', method: 'get', params: { days } })
}
