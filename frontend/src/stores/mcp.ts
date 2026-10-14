import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as mcpApi from '@/api/mcp'
import type { McpTool, PromptSpec, ResourceSpec, ToolCallResult } from '@/types/mcp'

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

  // MCP 资源 / 提示词（docs/interfaces.md §12 / §12.1）
  const resources = ref<ResourceSpec[]>([])
  const resourceTemplates = ref<ResourceSpec[]>([])
  const prompts = ref<PromptSpec[]>([])
  const loadingResources = ref(false)
  const loadingPrompts = ref(false)

  async function fetchTools() {
    loading.value = true
    try {
      tools.value = await mcpApi.listTools()
    } finally {
      loading.value = false
    }
  }

  async function fetchResources() {
    loadingResources.value = true
    try {
      const data = await mcpApi.listResources()
      resources.value = data.items ?? []
      resourceTemplates.value = data.templates ?? []
    } finally {
      loadingResources.value = false
    }
  }

  async function fetchPrompts() {
    loadingPrompts.value = true
    try {
      const data = await mcpApi.listPrompts()
      prompts.value = data.items ?? []
    } finally {
      loadingPrompts.value = false
    }
  }

  function readResource(uri: string) {
    return mcpApi.readResource(uri)
  }

  function renderPrompt(name: string, args: Record<string, unknown>) {
    return mcpApi.renderPrompt(name, args)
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

  return {
    tools,
    loading,
    callHistory,
    resources,
    resourceTemplates,
    prompts,
    loadingResources,
    loadingPrompts,
    fetchTools,
    fetchResources,
    fetchPrompts,
    readResource,
    renderPrompt,
    callTool,
  }
})
