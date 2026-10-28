export interface JsonSchemaProperty {
  type?: string
  description?: string
  enum?: unknown[]
  default?: unknown
  items?: JsonSchemaProperty
  /** 数值范围（§15 冻结 schema 里的 limit 等）。 */
  minimum?: number
  maximum?: number
  /** 字符串格式，如 `date` / `date-time`。 */
  format?: string
  /** 嵌套对象属性（用于分组渲染）。 */
  properties?: Record<string, JsonSchemaProperty>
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
  /**
   * 传输形态（`docs/interfaces.md §18.3`）：本期**只有** `http`。
   * 其它形态在 `POST /api/v1/mcp/external` 入口即 400，不进登记表。
   */
  transport: 'http'
  auth_ref?: unknown
  enabled: boolean
  created_at?: string
}

/**
 * `POST /api/v1/mcp/external` 请求体。
 *
 * `transport` 在类型上锁死为 `http`，让「发出不受支持的传输形态」在编译期就不可能
 * （运行时由后端入口校验兜底，§18.3）。
 */
export interface ExternalTargetPayload {
  name: string
  url: string
  transport: 'http'
  enabled: boolean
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
  /** 每工具日调用配额；`null` = 不限额（interfaces.md §10.2）。 */
  daily_quota?: number | null
}

/** `PUT` 请求体：整条覆盖；限额传 `null` 表示回落全局默认。 */
export interface ToolPolicyPayload {
  enabled: boolean
  max_rows?: number | null
  max_bytes?: number | null
  timeout_secs?: number | null
  confirm_required: boolean
  qps?: number | null
  /** 省略或 `null` = 不限额；显式 `0` 会被后端 400 拒绝（前端先行拦截）。 */
  daily_quota?: number | null
}

/**
 * MCP 资源（`docs/interfaces.md` §12 / §12.1）。
 *
 * URI 形如 `db://<datasource_id>/schemas`、`db://<datasource_id>/tables`；
 * 资源模板的 URI 形如 `db://<datasource_id>/table/<schema>/<table>/ddl`。
 */
export interface ResourceSpec {
  uri: string
  /** 展示名，含数据源名。 */
  name: string
  description: string
  /** `application/json`（schemas / tables）或 `application/sql`（ddl）。 */
  mime_type: string
}

/** `GET /mcp/resources` 响应：物化资源 + 资源模板（§12.1）。 */
export interface ResourceList {
  items: ResourceSpec[]
  templates: ResourceSpec[]
}

/** `POST /mcp/resources/read` 响应。 */
export interface ResourceBody {
  uri: string
  mime_type: string
  text: string
}

export interface PromptArgument {
  name: string
  description: string
  required: boolean
}

/** 提示词模板（全局，不随数据源变化）。 */
export interface PromptSpec {
  name: string
  description: string
  arguments: PromptArgument[]
}

/** `GET /mcp/prompts` 响应。 */
export interface PromptList {
  items: PromptSpec[]
}

/** 渲染后的提示词消息；`role` 为 `user | assistant`。 */
export interface PromptMessageBody {
  role: string
  text: string
}

/** `POST /mcp/prompts/{name}/render` 响应。 */
export interface PromptBody {
  description: string
  messages: PromptMessageBody[]
}

/** `POST /api/v1/mcp/sql/precheck` 响应（`docs/interfaces.md` §15.1）。 */
export interface SqlPrecheckResult {
  allowed: boolean
  /** 被拒原因；`allowed === true` 时缺省。 */
  reason?: string
}

/**
 * `describe_table` 输出（§15.2 增补字段全部为可选，向后兼容旧数据）。
 *
 * SQLite 无列注释（`comment` 恒空）、`estimated_rows` 是估算值，界面须标注「估算」。
 */
export interface CatalogColumn {
  name: string
  data_type: string
  nullable: boolean
  default?: string | null
  primary_key: boolean
  comment?: string | null
}

export interface CatalogForeignKey {
  name?: string | null
  columns: string[]
  referenced_table: string
  referenced_columns: string[]
}

export interface CatalogTableSchema {
  schema: string
  name: string
  columns: CatalogColumn[]
  indexes?: Array<{ name?: string; columns?: string[]; unique?: boolean }>
  foreign_keys?: CatalogForeignKey[]
  estimated_rows?: number | null
}
