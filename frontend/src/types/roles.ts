/**
 * 角色授权（`docs/interfaces.md` §11）。
 *
 * 一条授权覆盖「某角色在某一点」的判定：存在记录即以其 `allow` 为准，因此
 * `allow = false` 可以用来**收回**单项权限。未配置的项按默认角色矩阵判定。
 */
export type GrantKind = 'datasource' | 'tool' | 'operation'

export interface Grant {
  kind: GrantKind
  /** 数据源 ID / 裸工具名 / 操作名（见 OPERATIONS）。 */
  target: string
  allow: boolean
}

export interface RoleGrants {
  role: string
  grants: Grant[]
}

/** 与后端 `role_grants.kind` 的 CHECK 一致。 */
export const GRANT_KINDS: GrantKind[] = ['datasource', 'tool', 'operation']

/** 与 `platform_core::Permission::ALL` 一致（`operation` 的 target 取值）。 */
export const OPERATIONS = [
  'datasource:read',
  'datasource:write',
  'tool:call',
  'audit:read',
  'settings:manage',
  'user:manage',
  'role:manage',
  'tenant:manage',
  // 特权写（interfaces.md §20.3）：默认仅 admin；可显式授予 operator / viewer。
  'db:write',
] as const

/** 可编辑的角色：`admin` 不可改写（后端会拒绝，防止把自己锁死）。 */
export const EDITABLE_ROLES = ['operator', 'viewer'] as const
