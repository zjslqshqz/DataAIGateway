import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as mcpApi from '@/api/mcp'
import type { McpTool, ToolCallResult } from '@/types/mcp'

export interface CallHistoryItem {
  id: string
  tool: string
  args: Record<string, unknown>
  result?: ToolCallResult
  error?: string
  at: number
}

export const useMcpStore = defineStore('mcp', () => {
  const tools = ref<McpTool[]>([])
  const loading = ref(false)
  const callHistory = ref<CallHistoryItem[]>([])

  async function fetchTools() {
    loading.value = true
    try {
      tools.value = await mcpApi.listTools()
    } finally {
      loading.value = false
    }
  }

  async function callTool(name: string, args: Record<string, unknown>) {
    const entry: CallHistoryItem = {
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      tool: name,
      args,
      at: Date.now(),
    }
    try {
      entry.result = await mcpApi.callTool(name, args)
      return entry.result
    } catch (e) {
      entry.error = e instanceof Error ? e.message : String(e)
      throw e
    } finally {
      callHistory.value = [entry, ...callHistory.value].slice(0, 50)
    }
  }

  return { tools, loading, callHistory, fetchTools, callTool }
})
