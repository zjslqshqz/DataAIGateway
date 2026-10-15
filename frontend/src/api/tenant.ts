import { request } from './request'
import type { NewTenant, Tenant, TenantPage } from '@/types/tenant'

/**
 * 租户管理（`docs/interfaces.md` §5.4）。
 *
 * 租户是**平台级**资源（非租户内资源）：仅 `default` 租户的 admin 可调用，其余按 403
 * 处理；`DELETE` 只允许删**空租户**，`default` 禁删。400/403/404/409 由响应拦截器
 * 统一提示，页面只在需要保留弹窗时吞掉异常。
 */

/** 列出全部租户；分页同 §2。 */
export function list(params: { page?: number; page_size?: number } = {}) {
  return request<TenantPage>({ url: '/tenants', method: 'get', params })
}

/** 取单个租户。 */
export function get(id: string) {
  return request<Tenant>({ url: `/tenants/${encodeURIComponent(id)}`, method: 'get' })
}

/** 新建租户。 */
export function create(body: NewTenant) {
  return request<Tenant>({ url: '/tenants', method: 'post', data: body })
}

/** 改租户名称。 */
export function rename(id: string, name: string) {
  return request<Tenant>({
    url: `/tenants/${encodeURIComponent(id)}`,
    method: 'patch',
    data: { name },
  })
}

/** 删除租户（仅空租户）。 */
export function remove(id: string) {
  return request<void>({ url: `/tenants/${encodeURIComponent(id)}`, method: 'delete' })
}
