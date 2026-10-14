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
  /** 网关返回的带前缀工具名可解析出所属数据源 */
  datasource_id?: string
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
