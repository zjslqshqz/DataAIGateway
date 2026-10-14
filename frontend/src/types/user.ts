export type Role = 'admin' | 'operator' | 'viewer'

/** 见 docs/interfaces.md §5.2：GET /api/v1/auth/userinfo 返回结构 */
export interface UserInfo {
  username: string
  tenant_id: string
  role: Role
  datasource_ids: string[]
}
