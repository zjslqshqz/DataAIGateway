import { request } from './request'

/** 列脱敏策略（interfaces.md §25.2 / §37）。 */
export type MaskStrategy = 'full' | 'partial' | 'null'

export interface MaskRule {
  column: string
  strategy: MaskStrategy
}

export interface MaskPolicy {
  id: string
  name: string
  rules: MaskRule[]
  updated_at: string
}

export interface MaskPolicySummary {
  id: string
  name: string
  rule_count: number
  updated_at: string
}

export function listPolicies() {
  return request<{ items: MaskPolicySummary[] }>({ url: '/mask-policies', method: 'get' })
}

export function getPolicy(id: string) {
  return request<MaskPolicy>({ url: `/mask-policies/${encodeURIComponent(id)}`, method: 'get' })
}

export function createPolicy(body: { name: string; rules: MaskRule[] }) {
  return request<MaskPolicy>({ url: '/mask-policies', method: 'post', data: body })
}

export function updatePolicy(id: string, body: { name: string; rules: MaskRule[] }) {
  return request<MaskPolicy>({
    url: `/mask-policies/${encodeURIComponent(id)}`,
    method: 'put',
    data: body,
  })
}

export function deletePolicy(id: string) {
  return request<void>({
    url: `/mask-policies/${encodeURIComponent(id)}`,
    method: 'delete',
  })
}

export function getBinding(datasourceId: string) {
  return request<{ policy_id: string | null }>({
    url: `/datasources/${encodeURIComponent(datasourceId)}/mask-policy`,
    method: 'get',
  })
}

export function setBinding(datasourceId: string, policyId: string | null) {
  return request<{ policy_id: string | null }>({
    url: `/datasources/${encodeURIComponent(datasourceId)}/mask-policy`,
    method: 'put',
    data: { policy_id: policyId },
  })
}
