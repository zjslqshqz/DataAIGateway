import { request } from './request'
import type { SystemSettings } from '@/types/settings'

export function get() {
  return request<SystemSettings>({ url: '/settings', method: 'get' })
}

export function update(data: Partial<SystemSettings>) {
  // 服务端 DTO 是 `{ settings: { ... } }`（platform-admin/src/dto.rs:640）：此前直接把
  // 扁平 key 发上去，axum 反序列化失败返回 422，设置页的保存（限流与主题）实际一直不可用——
  // 由 e2e `17-tool-policy-quota.spec.ts` 首次覆盖时暴露。
  return request<SystemSettings>({ url: '/settings', method: 'put', data: { settings: data } })
}
