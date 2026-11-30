import * as dsApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import type { DataSourceType } from '@/types/datasource'
import type { SqlSchemaContext, SqlSchemaMap } from '@/types/sql'

/** Completion metadata lives for 5 minutes; failures retry sooner. */
const SUCCESS_TTL = 5 * 60_000
const FAILURE_TTL = 60_000
/** Cap the table names injected into CodeMirror's completion source. */
export const MAX_COMPLETION_TABLES = 2000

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
 * same tab cannot reuse another user's schema. The editor only needs
 * keyword/table completion in P1; columns arrive with the P2 metadata endpoint.
 */
export function useSqlSchema() {
  const cache = new Map<string, CacheEntry>()

  async function load(datasourceId: string): Promise<SqlSchemaContext | null> {
    const cached = cache.get(datasourceId)
    if (cached && Date.now() - cached.at < cached.ttl) return cached.value

    let context: SqlSchemaContext | null = null
    let ttl = FAILURE_TTL
    try {
      const [detail, tables] = await Promise.allSettled([
        dsApi.getDetail(datasourceId),
        mcpApi.readResource(`db://${datasourceId}/tables`),
      ])

      const dbType: DataSourceType = detail.status === 'fulfilled' ? detail.value.db_type : 'mysql'
      let schema: SqlSchemaMap | null = null
      let truncated = false

      if (tables.status === 'fulfilled') {
        const parsed = JSON.parse(tables.value.text) as unknown
        if (Array.isArray(parsed)) {
          const map: SqlSchemaMap = {}
          let count = 0
          for (const item of parsed as TableInfo[]) {
            if (!item || typeof item.name !== 'string' || !item.name) continue
            if (count >= MAX_COMPLETION_TABLES) {
              truncated = true
              break
            }
            const schemaName = item.schema || 'main'
            const bucket = (map[schemaName] ??= {})
            bucket[item.name] = []
            count += 1
          }
          if (count > 0) schema = map
        }
      }

      context = { dbType, schema, truncated }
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
