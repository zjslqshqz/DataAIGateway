import type { Role } from './user'

/** 见 docs/interfaces.md §18.2。列表项永不包含 hash，也永不包含明文。 */
export interface ApiKey {
  id: string
  name: string
  role: Role
  datasource_ids: string[]
  enabled: boolean
  revoked_at: string | null
  last_used_at: string | null
  /** 硬过期时间（§38）；null = 永不过期。 */
  expires_at: string | null
  created_at: string
}

/**
 * POST /api/v1/api-keys 请求体。
 *
 * - `role` 不得高于签发者（admin > operator > viewer），否则 403；
 * - `datasource_ids` 必须属于本租户；缺省 / 空数组 = 本租户全部数据源（§18.1）。
 */
export interface NewApiKey {
  name: string
  role?: Role
  datasource_ids?: string[]
  expires_at?: string | null
}

/** PATCH /api/v1/api-keys/{id}：只改元数据，不动明文（§38.2）。 */
export interface UpdateApiKey {
  name?: string
  role?: Role
  datasource_ids?: string[]
  expires_at?: string | null
}

/** 201 响应：`raw_key` **只出现这一次**，之后无法取回。 */
export interface CreatedApiKey {
  key: ApiKey
  raw_key: string
}
