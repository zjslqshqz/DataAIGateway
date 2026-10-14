/**
 * 数据库 MCP 工具的命名约定（`docs/interfaces.md` §8.2）。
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
] as const

export type BaseTool = (typeof BASE_TOOLS)[number]

/**
 * 从限定工具名反解所属数据源 ID；名称不以任一基础工具名结尾时返回 `undefined`
 * （例如外部联邦工具，它们的前缀是 MCP 目标名而非数据源 ID）。
 */
export function datasourceOf(name: string): string | undefined {
  for (const base of BASE_TOOLS) {
    const suffix = `_${base}`
    if (name.endsWith(suffix)) return name.slice(0, -suffix.length)
  }
  return undefined
}

/** 由数据源 ID 与基础工具名拼出限定名（`<datasource_id>_<base>`）。 */
export function qualifiedToolName(datasourceId: string, base: BaseTool): string {
  return `${datasourceId}_${base}`
}
