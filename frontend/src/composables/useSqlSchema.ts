import * as dsApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import type { DataSourceType } from '@/types/datasource'
import type { DataSourceSchema, SqlSchemaContext, SqlSchemaMap } from '@/types/sql'

/** Completion metadata lives for 5 minutes; failures retry sooner. */
const SUCCESS_TTL = 5 * 60_000
const FAILURE_TTL = 60_000
/** Cap the table names injected into CodeMirror's completion source. */
export const MAX_COMPLETION_TABLES = 2000
/** Column metadata covers at most this many default-schema tables (§52 limit). */
export const SCHEMA_PAGE_LIMIT = 100

interface TableInfo {
  schema?: string | null
  name?: string
  table_type?: string | null
}

interface CacheEntry {
  at: number
  ttl: number
  value: SqlSchemaContext | null
}

/**
 * Per-component cache (not module-level) so a logout / account switch in the
 * same tab cannot reuse another user's schema.
 *
 * Table names come from `db://<ds>/tables` (all schemas, cheap); column metadata
 * for the default schema comes from §52 `GET /datasources/{id}/schema` and is
 * merged on top. Either source may fail without blocking the editor.
 */
export function useSqlSchema() {
  const cache = new Map<string, CacheEntry>()

  async function load(datasourceId: string): Promise<SqlSchemaContext | null> {
    const cached = cache.get(datasourceId)
    if (cached && Date.now() - cached.at < cached.ttl) return cached.value

    let context: SqlSchemaContext | null = null
    let ttl = FAILURE_TTL
    try {
      const [detail, tablesResult, schemaResult] = await Promise.allSettled([
        dsApi.getDetail(datasourceId),
        mcpApi.readResource(`db://${datasourceId}/tables`),
        dsApi.getSchema(datasourceId, { limit: SCHEMA_PAGE_LIMIT }),
      ])

      const dbType: DataSourceType = detail.status === 'fulfilled' ? detail.value.db_type : 'mysql'
      const map: SqlSchemaMap = {}
      let count = 0
      let truncated = false

      const addTable = (schemaName: string, name: string, columns: string[]) => {
        if (!name) return
        if (count >= MAX_COMPLETION_TABLES) {
          truncated = true
          return
        }
        const bucket = (map[schemaName] ??= {})
        const existing = bucket[name]
        if (!existing) count += 1
        // The table resource carries no columns; never overwrite the §52 data.
        if (!existing || columns.length > 0) bucket[name] = columns
      }

      let defaultSchema: string | undefined
      if (schemaResult.status === 'fulfilled') {
        const page: DataSourceSchema = schemaResult.value
        defaultSchema = page.schema
        if (page.truncated) truncated = true
        for (const table of page.tables) {
          addTable(
            page.schema,
            table.name,
            table.columns.map((column) => column.name),
          )
        }
      }

      if (tablesResult.status === 'fulfilled') {
        const parsed = JSON.parse(tablesResult.value.text) as unknown
        if (Array.isArray(parsed)) {
          for (const item of parsed as TableInfo[]) {
            if (!item || typeof item.name !== 'string') continue
            addTable(item.schema || 'main', item.name, [])
          }
        }
      }

      const schema = Object.keys(map).length > 0 ? map : null
      context = { dbType, schema, defaultSchema, truncated }
      ttl = SUCCESS_TTL
    } catch {
      context = null
    }

    cache.set(datasourceId, { at: Date.now(), ttl, value: context })
    return context
  }

  function clear() {
    cache.clear()
  }

  return { load, clear }
}
