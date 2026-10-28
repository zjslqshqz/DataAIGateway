import { request } from './request'
import type {
  ExternalTarget,
  ExternalTargetPayload,
  McpTool,
  PromptBody,
  PromptList,
  ResourceBody,
  ResourceList,
  SqlPrecheckResult,
  ToolCallResult,
  ToolPolicy,
  ToolPolicyPayload,
} from '@/types/mcp'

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

export function createExternal(data: ExternalTargetPayload) {
  return request<ExternalTarget>({ url: '/mcp/external', method: 'post', data })
}

export function removeExternal(id: string) {
  return request<void>({ url: `/mcp/external/${id}`, method: 'delete' })
}

/**
 * MCP 资源 / 提示词的 REST 镜像（`docs/interfaces.md` §12 / §12.1）。
 *
 * 响应形状在此冻结：`list` 返回 `{ items, templates }` / `{ items }`，
 * `read` / `render` 返回资源正文 / 渲染后的提示词消息。
 */
export function listResources() {
  return request<ResourceList>({ url: '/mcp/resources', method: 'get' })
}

export function readResource(uri: string) {
  return request<ResourceBody>({ url: '/mcp/resources/read', method: 'post', data: { uri } })
}

export function listPrompts() {
  return request<PromptList>({ url: '/mcp/prompts', method: 'get' })
}

export function renderPrompt(name: string, args: Record<string, unknown>) {
  return request<PromptBody>({
    url: `/mcp/prompts/${encodeURIComponent(name)}/render`,
    method: 'post',
    data: { arguments: args },
  })
}

/**
 * SQL 只读预检（`docs/interfaces.md` §15.1）。仅判定、不执行；守卫与
 * `execute_query` 共用后端同一份 `guard_sql`。
 */
export function sqlPrecheck(datasourceId: string, sql: string) {
  return request<SqlPrecheckResult>({
    url: '/mcp/sql/precheck',
    method: 'post',
    data: { datasource_id: datasourceId, sql },
  })
}
