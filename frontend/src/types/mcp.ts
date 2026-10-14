export interface JsonSchemaProperty {
  type?: string
  description?: string
  enum?: unknown[]
  default?: unknown
  items?: JsonSchemaProperty
}

export interface JsonSchema {
  type: 'object'
  properties?: Record<string, JsonSchemaProperty>
  required?: string[]
}

export interface McpTool {
  name: string
  description?: string
  input_schema?: JsonSchema
}

export interface ToolCallResult {
  truncated?: boolean
  rows?: number
  duration_ms?: number
  content?: unknown
  [key: string]: unknown
}

export interface ExternalTarget {
  id: string
  tenant_id?: string
  name: string
  url: string
  transport: 'http' | 'stdio'
  auth_ref?: unknown
  enabled: boolean
  created_at?: string
}

/**
 * 单个工具的治理策略（`docs/interfaces.md` §10）。
 *
 * `GET`/`PUT` 返回的都是**合成后**的策略：未配置时给出全局默认值
 * （`enabled=true`、各限额为 `null`）。
 */
export interface ToolPolicy {
  /** 限定工具名，如 `prod-pg_execute_query`。 */
  name: string
  datasource_id: string
  /** 裸工具名，如 `execute_query`。 */
  tool: string
  enabled: boolean
  max_rows?: number | null
  max_bytes?: number | null
  timeout_secs?: number | null
  confirm_required: boolean
  qps?: number | null
}

/** `PUT` 请求体：整条覆盖；限额传 `null` 表示回落全局默认。 */
export interface ToolPolicyPayload {
  enabled: boolean
  max_rows?: number | null
  max_bytes?: number | null
  timeout_secs?: number | null
  confirm_required: boolean
  qps?: number | null
}
