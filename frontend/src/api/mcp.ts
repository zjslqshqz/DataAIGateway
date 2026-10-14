import { request } from './request'
import type { ExternalTarget, McpTool, ToolCallResult } from '@/types/mcp'

export function listTools() {
  return request<McpTool[]>({ url: '/mcp/tools', method: 'get' })
}

export function callTool(name: string, args: Record<string, unknown>) {
  return request<ToolCallResult>({
    url: `/mcp/tools/${encodeURIComponent(name)}/call`,
    method: 'post',
    data: { arguments: args },
  })
}

export function listExternal() {
  return request<ExternalTarget[]>({ url: '/mcp/external', method: 'get' })
}

export function createExternal(data: Partial<ExternalTarget>) {
  return request<ExternalTarget>({ url: '/mcp/external', method: 'post', data })
}

export function removeExternal(id: string) {
  return request<void>({ url: `/mcp/external/${id}`, method: 'delete' })
}
