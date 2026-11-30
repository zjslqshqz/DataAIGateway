export type Role = 'admin' | 'operator' | 'viewer'

/** 角色词表（与后端 `role` 校验一致）。 */
export const ROLES: Role[] = ['admin', 'operator', 'viewer']

/** 见 docs/interfaces.md §5.2：GET /api/v1/auth/userinfo 返回结构 */
export interface UserInfo {
  username: string
  tenant_id: string
  /** 全局时区（interfaces §39.3），用于统一格式化时间。 */
  timezone?: string
  role: Role
  datasource_ids: string[]
}

/**
 * 见 docs/interfaces.md §5.3（用户管理端点，2026-10-15 冻结）。
 * 列表项 / 创建响应；**永不包含 `password_hash` / `tenant_id`**。
 */
export interface User {
  id: string
  username: string
  role: Role
  /** §5.3 / §51：是否已启用 TOTP 两步验证（secret 永不下发）。 */
  totp_enabled: boolean
  created_at: string
}

export interface UserPage {
  items: User[]
  total: number
  page: number
  page_size: number
}

/** POST /api/v1/users 请求体。`password` 明文仅入站，服务端 Argon2id 落库。 */
export interface NewUser {
  username: string
  password: string
  role: Role
}
