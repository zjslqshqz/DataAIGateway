import type { AxiosError } from 'axios'

import { apiErrorCode } from '@/utils/apiError'

/**
 * MCP 调用的错误分类（`docs/optimization-plan.md` §2.3 + `docs/interfaces.md` §15.3）。
 *
 * 按 HTTP 码分类，每类给一条处置建议（文案走 i18n `mcp.err.*`）。SQL 拒绝与普通
 * 参数错误同为 400，用后端文案区分（守卫拒绝固定含 "read-only guard"）。
 */
export type McpErrorKind =
  'sql' | 'param' | 'auth' | 'notFound' | 'rateLimit' | 'server' | 'timeout' | 'network' | 'unknown'

export interface ClassifiedMcpError {
  kind: McpErrorKind
  status?: number
  message: string
}

function messageOf(error: unknown): string {
  const e = error as AxiosError<{ message?: string }> | undefined
  const fromBody = e?.response?.data?.message
  if (typeof fromBody === 'string' && fromBody) return fromBody
  if (error instanceof Error && error.message) return error.message
  return ''
}

export function classifyMcpError(error: unknown): ClassifiedMcpError {
  const e = error as AxiosError | undefined
  const status = e?.response?.status
  const message = messageOf(error)
  const lower = message.toLowerCase()

  // §45: prefer the stable business code; fall back to the legacy HTTP/message
  // classification for older servers or non-envelope failures.
  switch (apiErrorCode(error)) {
    case 'sql_rejected':
    case 'sql_parse_error':
      return { kind: 'sql', status, message }
    case 'invalid_argument':
    case 'confirmation_required':
    case 'conflict':
    case 'transaction_rejected':
    case 'transaction_limit_reached':
      return { kind: 'param', status, message }
    case 'unauthorized':
    case 'forbidden':
      return { kind: 'auth', status, message }
    case 'datasource_not_found':
    case 'credential_not_found':
    case 'tool_not_found':
    case 'transaction_not_found':
    case 'not_found':
      return { kind: 'notFound', status, message }
    case 'quota_exceeded':
    case 'rate_limited':
      return { kind: 'rateLimit', status, message }
    case 'config_error':
    case 'database_error':
    case 'internal_error':
      return { kind: 'server', status, message }
  }

  if (e?.code === 'ECONNABORTED') {
    return { kind: 'timeout', status, message }
  }

  switch (status) {
    case 400:
      // 只读守卫拒绝的固定文案：SQL rejected by read-only guard: …
      if (lower.includes('guard') || lower.includes('sql')) {
        return { kind: 'sql', status, message }
      }
      return { kind: 'param', status, message }
    case 403:
      return { kind: 'auth', status, message }
    case 404:
      return { kind: 'notFound', status, message }
    case 429:
      return { kind: 'rateLimit', status, message }
    default:
      if (status != null && status >= 500) return { kind: 'server', status, message }
      if (e?.request && status == null) return { kind: 'network', status, message }
      return { kind: 'unknown', status, message }
  }
}
