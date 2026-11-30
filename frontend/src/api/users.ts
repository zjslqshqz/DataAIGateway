import { request } from './request'
import type { NewUser, Role, User, UserPage } from '@/types/user'

/**
 * 用户管理（`docs/interfaces.md` §5.3，admin only）。
 *
 * 所有端点都限定在**调用者租户**内；`{id}` 不属于本租户时后端按 404 处理。
 * 409 分支（用户名重复 / 自删 / 最后一个 admin 降级或删除）由响应拦截器统一提示。
 */

/** 列出租户内用户；分页 / 排序同 §2、§2.1。 */
export function list(
  params: {
    page?: number
    page_size?: number
    sort_by?: string
    order?: 'asc' | 'desc'
  } = {},
) {
  return request<UserPage>({ url: '/users', method: 'get', params })
}

/** 创建用户。 */
export function create(body: NewUser) {
  return request<User>({ url: '/users', method: 'post', data: body })
}

/** 修改用户角色。 */
export function updateRole(id: string, role: Role) {
  return request<User>({
    url: `/users/${encodeURIComponent(id)}/role`,
    method: 'patch',
    data: { role },
  })
}

/** 删除用户。 */
export function remove(id: string) {
  return request<void>({ url: `/users/${encodeURIComponent(id)}`, method: 'delete' })
}

/** 吊销该用户的全部已签发令牌（§23.3）：下一个请求即 401，需重新登录。 */
export function revokeTokens(id: string) {
  return request<void>({
    url: `/users/${encodeURIComponent(id)}/tokens/revoke`,
    method: 'post',
  })
}

/** §5.3 / §51：清空该用户 TOTP 绑定并吊销现有会话（管理员重置）。 */
export function resetTotp(id: string) {
  return request<void>({
    url: `/users/${encodeURIComponent(id)}/totp/reset`,
    method: 'post',
  })
}
