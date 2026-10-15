/**
 * 见 docs/interfaces.md §5.4（租户管理端点，2026-10-15 冻结）。
 * 形状即 `platform_storage::Tenant` 的序列化结果，与 §5.3 用户端点同一套风格。
 */
export interface Tenant {
  id: string
  name: string
  created_at: string
}

export interface TenantPage {
  items: Tenant[]
  total: number
  page: number
  page_size: number
}

/** POST /api/v1/tenants 请求体；`id` 省略时由服务端生成 UUID。 */
export interface NewTenant {
  id?: string
  name: string
}
