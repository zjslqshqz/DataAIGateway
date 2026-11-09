/**
 * 数据库 MCP 工具的命名约定（`docs/interfaces.md` §8.2 / §20.1）。
 *
 * 工具在 MCP 端点与 admin API 上都以限定名 `<数据源ID>_<基础工具名>` 出现
 * （如 `prod-pg_list_tables`），因此「反解所属数据源」与「拼出限定名」这两件事
 * 集中在这里，供 MCP 工具页与工具策略页共用，避免各自维护一份基础工具名。
 */
export const BASE_TOOLS = [
  'list_schemas',
  'list_tables',
  'describe_table',
  'execute_query',
  'sample_data',
  'search_schema',
  'search_schema_page',
  'inspect_metadata',
  'sample_tables',
  'table_stats',
  'schema_snapshot',
] as const

/**
 * 特权写工具（§20.1）：**不在** `BASE_TOOLS` 里——只读语义不变，它默认全关，
 * 需四重门（全局开关 + 数据源 `write_enabled` + `db:write` + 显式策略）。
 */
export const WRITE_TOOL = 'execute_statement'

export type BaseTool = (typeof BASE_TOOLS)[number]

/** 数据源目标可用的全部工具名：11 个只读工具 + 1 个特权写工具。 */
export type DataSourceTool = BaseTool | typeof WRITE_TOOL

/** 数据源目标可配置的全部工具名（授权矩阵 / 策略页的下拉用）。 */
export const DATA_SOURCE_TOOLS: readonly DataSourceTool[] = [...BASE_TOOLS, WRITE_TOOL]

/**
 * 从限定工具名反解所属数据源 ID；名称不以任一工具名结尾时返回 `undefined`
 * （例如外部联邦工具，它们的前缀是 MCP 目标名而非数据源 ID）。
 */
export function datasourceOf(name: string): string | undefined {
  for (const base of DATA_SOURCE_TOOLS) {
    const suffix = `_${base}`
    if (name.endsWith(suffix)) return name.slice(0, -suffix.length)
  }
  return undefined
}

/** 由数据源 ID 与工具名拼出限定名（`<datasource_id>_<base>`）。 */
export function qualifiedToolName(datasourceId: string, base: DataSourceTool): string {
  return `${datasourceId}_${base}`
}

/** 是否为特权写工具（危险标记、跳过只读预检都用它，§20.7）。 */
export function isWriteTool(name: string): boolean {
  return name.endsWith(`_${WRITE_TOOL}`)
}
