import { request } from './request'
import type { ApiKey, CreatedApiKey, NewApiKey } from '@/types/apiKey'

/**
 * Agent API Key 管理（`docs/interfaces.md` §18.2）。
 *
 * 全部端点限定在调用者租户内；跨租户 / 不存在的 `{id}` 后端按 404 处理。
 * 明文只在 `create` 的响应里出现一次，列表与吊销都不会回传。
 */

export function list() {
  return request<ApiKey[]>({ url: '/api-keys', method: 'get' })
}

export function create(body: NewApiKey) {
  return request<CreatedApiKey>({ url: '/api-keys', method: 'post', data: body })
}

export function revoke(id: string) {
  return request<void>({ url: `/api-keys/${encodeURIComponent(id)}`, method: 'delete' })
}
