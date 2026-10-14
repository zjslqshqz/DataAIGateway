import { request } from './request'
import type { ExternalTarget, McpTool, ToolCallResult, ToolPolicy, ToolPolicyPayload } from '@/types/mcp'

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

/** 读取单个工具的治理策略（未配置时返回全局默认值）。 */
export function getToolPolicy(name: string) {
  return request<ToolPolicy>({
    url: `/mcp/tools/${encodeURIComponent(name)}/policy`,
    method: 'get',
  })
}

/** 覆盖单个工具的治理策略；`enabled: true` 且限额留空即恢复默认。 */
export function updateToolPolicy(name: string, data: ToolPolicyPayload) {
  return request<ToolPolicy>({
    url: `/mcp/tools/${encodeURIComponent(name)}/policy`,
    method: 'put',
    data,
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
