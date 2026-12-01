import { getToken } from '@/utils/auth'
import { request } from './request'

/** §57 AI session workspace. */

export interface AiSessionContext {
  datasource_ids?: string[]
  tables?: { schema: string; table: string }[]
  doc_revision_ids?: string[]
}

export interface AiSessionSummary {
  id: string
  title: string
  created_at: string
  updated_at: string
}

export interface AiMessage {
  seq: number
  role: 'user' | 'assistant'
  content: string
  created_at: string
}

export interface AiToolCall {
  message_seq: number
  call_index: number
  tool_name: string
  arguments: Record<string, unknown>
  status: 'ok' | 'error' | 'denied'
  result_excerpt: string | null
  error: string | null
  created_at: string
}

export interface AiSessionDetail extends AiSessionSummary {
  context: AiSessionContext
  messages: AiMessage[]
  tool_calls: AiToolCall[]
}

export interface AiPromptTemplate {
  id: string
  name: string
  system_prompt: string
  version: number
  builtin: boolean
  created_at: string | null
  updated_at: string | null
}

export function listSessions(limit = 50) {
  return request<{ items: AiSessionSummary[] }>({
    url: '/ai/sessions',
    method: 'get',
    params: { limit },
  })
}

export function createSession(body: { title?: string; context: AiSessionContext }) {
  return request<AiSessionSummary & { context: AiSessionContext }>({
    url: '/ai/sessions',
    method: 'post',
    data: body,
  })
}

export function getSession(id: string) {
  return request<AiSessionDetail>({
    url: `/ai/sessions/${encodeURIComponent(id)}`,
    method: 'get',
  })
}

export function deleteSession(id: string) {
  return request<void>({ url: `/ai/sessions/${encodeURIComponent(id)}`, method: 'delete' })
}

export function listTemplates() {
  return request<{ items: AiPromptTemplate[] }>({
    url: '/ai/prompt-templates',
    method: 'get',
  })
}

export function createTemplate(body: { name: string; system_prompt: string }) {
  return request<AiPromptTemplate>({
    url: '/ai/prompt-templates',
    method: 'post',
    data: body,
  })
}

export function updateTemplate(id: string, body: { name: string; system_prompt: string }) {
  return request<AiPromptTemplate>({
    url: `/ai/prompt-templates/${encodeURIComponent(id)}`,
    method: 'put',
    data: body,
  })
}

export function deleteTemplate(id: string) {
  return request<void>({
    url: `/ai/prompt-templates/${encodeURIComponent(id)}`,
    method: 'delete',
  })
}

export interface AiStreamHandlers {
  onDelta?: (text: string) => void
  onReasoning?: (text: string) => void
  onToolCall?: (payload: { call_index: number; tool: string; arguments: Record<string, unknown> }) => void
  onToolResult?: (payload: {
    call_index: number
    status: 'ok' | 'error' | 'denied'
    error?: string | null
  }) => void
  onError?: (payload: { code: string; message: string }) => void
  onDone?: (payload: { message_seq: number; duration_ms: number; tool_calls: number }) => void
}

/**
 * POST the SSE message stream. `EventSource` cannot POST, so this reads the
 * `text/event-stream` body manually and dispatches `event:`/`data:` frames.
 */
export async function streamMessage(
  sessionId: string,
  body: {
    content: string
    prompt_template_id?: string
    use_tools?: boolean
    approve_write_tools?: boolean
  },
  handlers: AiStreamHandlers,
  signal?: AbortSignal,
): Promise<void> {
  const base = import.meta.env.VITE_API_BASE_URL || '/api/v1'
  const token = getToken()
  const response = await fetch(`${base}/ai/sessions/${encodeURIComponent(sessionId)}/messages`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: JSON.stringify(body),
    signal,
  })
  if (!response.ok) {
    let message = `HTTP ${response.status}`
    try {
      const payload = (await response.json()) as { message?: string }
      if (payload?.message) message = payload.message
    } catch {
      /* keep the status text */
    }
    throw new Error(message)
  }
  const reader = response.body?.getReader()
  if (!reader) return

  const decoder = new TextDecoder()
  let buffer = ''
  const dispatch = (event: string, data: unknown) => {
    const payload = data as Record<string, unknown>
    if (event === 'delta') handlers.onDelta?.(String(payload.text ?? ''))
    else if (event === 'reasoning') handlers.onReasoning?.(String(payload.text ?? ''))
    else if (event === 'tool_call') handlers.onToolCall?.(payload as never)
    else if (event === 'tool_result') handlers.onToolResult?.(payload as never)
    else if (event === 'error') handlers.onError?.(payload as never)
    else if (event === 'done') handlers.onDone?.(payload as never)
  }

  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    buffer += decoder.decode(value, { stream: true })
    let boundary = buffer.indexOf('\n\n')
    while (boundary >= 0) {
      const frame = buffer.slice(0, boundary)
      buffer = buffer.slice(boundary + 2)
      let event = 'message'
      const data: string[] = []
      for (const line of frame.split('\n')) {
        if (line.startsWith('event:')) event = line.slice(6).trim()
        else if (line.startsWith('data:')) data.push(line.slice(5).trim())
      }
      if (data.length) {
        const raw = data.join('\n')
        let parsed: unknown = raw
        try {
          parsed = JSON.parse(raw)
        } catch {
          /* keep raw text */
        }
        dispatch(event, parsed)
      }
      boundary = buffer.indexOf('\n\n')
    }
  }
}
