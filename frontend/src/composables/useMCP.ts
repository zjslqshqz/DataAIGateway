import { onScopeDispose, ref, type Ref } from 'vue'
import {
  useMCP as useLibMCP,
  type MCPTool as LibMCPTool,
  type MCPToolResult as LibMCPToolResult,
} from '@aivue/mcp-client'
import { getToken } from '@/utils/auth'
import type { McpTool, ToolCallResult } from '@/types/mcp'

export interface UseMCPOptions {
  /** MCP 服务基础地址，默认取 VITE_MCP_BASE_URL（最终请求 {url}/mcp） */
  url?: string
  /** 创建后是否立即连接，默认 false */
  autoConnect?: boolean
}

function toMcpTool(tool: LibMCPTool): McpTool {
  return {
    name: tool.name,
    description: tool.description,
    input_schema: tool.inputSchema,
  }
}

function normalizeResult(res: LibMCPToolResult): ToolCallResult {
  const text = res.content?.find((c) => c.type === 'text')?.text
  let parsed: unknown = text
  if (typeof text === 'string') {
    try {
      parsed = JSON.parse(text)
    } catch {
      // 非 JSON，保留原文
    }
  }
  if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
    return { ...(parsed as Record<string, unknown>) }
  }
  return { content: parsed ?? null }
}

/**
 * 对 @aivue/mcp-client 的薄封装：固定 HTTP transport、注入 Bearer、暴露
 * connected / tools / callTool / refreshTools，作用域销毁时自动断开。
 * 便于后续替换底层库（如 @modelcontextprotocol/sdk）。
 */
export function useMCP(options: UseMCPOptions = {}) {
  const baseUrl = options.url ?? import.meta.env.VITE_MCP_BASE_URL ?? ''
  const url = `${baseUrl}/mcp`

  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`

  const lib = useLibMCP({
    transport: { type: 'http', url, headers },
    timeout: 30000,
  })

  const connected: Ref<boolean> = lib.connected
  const tools = ref<McpTool[]>([])
  const loading = lib.loading
  const error = lib.error

  async function refreshTools() {
    await lib.refreshTools()
    tools.value = (lib.tools.value ?? []).map(toMcpTool)
  }

  async function connect() {
    await lib.connect()
    await refreshTools()
  }

  function disconnect() {
    return lib.disconnect()
  }

  async function callTool(name: string, args: Record<string, unknown>): Promise<ToolCallResult> {
    const res = await lib.callTool({ name, arguments: args })
    return normalizeResult(res)
  }

  if (options.autoConnect) {
    connect().catch(() => {
      // 连接失败状态由 connected / error 反映
    })
  }

  onScopeDispose(() => {
    lib.disconnect().catch(() => {
      // 忽略卸载时的断开异常
    })
  })

  return { connected, tools, loading, error, connect, disconnect, refreshTools, callTool }
}
