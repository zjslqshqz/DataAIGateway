import { request } from './request'

/** §33 仪表盘统计：唯一来源 `audit_logs`，服务端聚合（不再由浏览器现算）。 */
export interface DashboardDay {
  date: string
  calls: number
  failed: number
  avg_duration_ms: number
}

export interface DashboardSummary {
  days: number
  from: string
  to: string
  today_calls: number
  total_calls: number
  failed_calls: number
  avg_duration_ms: number
  by_day: DashboardDay[]
}

export function summary(days: number) {
  return request<DashboardSummary>({ url: '/dashboard/summary', method: 'get', params: { days } })
}
