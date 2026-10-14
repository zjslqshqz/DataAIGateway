import { request } from './request'
import type { SystemSettings } from '@/types/settings'

export function get() {
  return request<SystemSettings>({ url: '/settings', method: 'get' })
}

export function update(data: Partial<SystemSettings>) {
  return request<SystemSettings>({ url: '/settings', method: 'put', data })
}
