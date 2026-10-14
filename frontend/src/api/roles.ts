import { request } from './request'
import type { Grant, RoleGrants } from '@/types/roles'

/** 读取某个角色当前已配置的授权（未配置则为空数组，判定回落到默认矩阵）。 */
export function getGrants(role: string) {
  return request<RoleGrants>({ url: `/roles/${encodeURIComponent(role)}/grants`, method: 'get' })
}

/** 整体替换某个角色的授权；传空数组即恢复默认矩阵。 */
export function updateGrants(role: string, grants: Grant[]) {
  return request<RoleGrants>({
    url: `/roles/${encodeURIComponent(role)}/grants`,
    method: 'put',
    data: { grants },
  })
}
