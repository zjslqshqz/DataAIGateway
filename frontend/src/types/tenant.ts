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

/** `DELETE /api/v1/tenants/{id}` 的删除行数，逐表出现（见 docs/interfaces.md §5.4.1）。 */
export interface TenantCascadeDeleted {
  tool_usage_daily: number
  role_grants: number
  tool_policies: number
  settings: number
  audit_logs: number
  api_keys: number
  external_mcp_targets: number
  datasources: number
  users: number
  tenants: number
}

/** `DELETE /api/v1/tenants/{id}?cascade=true` 的响应 `data`（§5.4.1）。 */
export interface TenantCascadeResult {
  tenant_id: string
  archive: { path: string; rows: number }
  deleted: TenantCascadeDeleted
}
