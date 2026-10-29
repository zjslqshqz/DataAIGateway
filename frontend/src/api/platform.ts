import { request } from './request'
import type { TenantOverviewPage } from '@/types/platform'

/**
 * 平台跨租户汇总（`docs/interfaces.md` §29）。
 *
 * 管理面**唯一**的跨租户读取面：返回各租户的计数，仅 `default` 租户的 admin 可
 * 调用，其余一律 403。页面据 403 展示专用提示（不是「加载失败」），因为对非平台
 * 运维来说这不是错误而是权限边界。
 */
export function tenantsOverview(params: { days?: number; page?: number; page_size?: number } = {}) {
  return request<TenantOverviewPage>({ url: '/platform/tenants/overview', method: 'get', params })
}
