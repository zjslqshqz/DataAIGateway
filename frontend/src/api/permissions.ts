import { request } from './request'

/**
 * 权限试算（`docs/interfaces.md` §27）：只读查询「这个用户实际能做什么」。
 *
 * 结果与「该用户真拿令牌调用」一致——后端复用同一个 `GrantStore` 与
 * `McpRouter::list_tools`，不是另写一套判定。
 */
export interface PermissionPreview {
  user_id: string
  tenant_id: string
  role: string
  operations: string[]
  tools: string[]
}

export function preview(userId: string) {
  return request<PermissionPreview>({
    url: `/users/${encodeURIComponent(userId)}/permissions`,
    method: 'get',
  })
}
