import * as dsApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import type { DataSourceType } from '@/types/datasource'
import type { DataSourceSchema, SqlSchemaContext, SqlSchemaMap } from '@/types/sql'

/** Completion metadata lives for 5 minutes; failures retry sooner. */
const SUCCESS_TTL = 5 * 60_000
const FAILURE_TTL = 60_000
/** Global cap on tables injected into CodeMirror's completion source. */
export const MAX_COMPLETION_TABLES = 2000
/** §52 allows at most 200 tables per page. */
export const SCHEMA_PAGE_LIMIT = 200
/** Safety cap on schemas / pages per editor session. */
const MAX_COMPLETION_SCHEMAS = 50
const MAX_PAGES_PER_SCHEMA = Math.ceil(MAX_COMPLETION_TABLES / SCHEMA_PAGE_LIMIT)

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

type Update = (context: SqlSchemaContext) => void

/**
 * Per-component cache (not module-level) so a logout / account switch in the
 * same tab cannot reuse another user's schema.
 *
 * - Table names come from `db://<ds>/tables` (all schemas, cheap) and are
 *   available immediately.
 * - Column metadata comes from §52, loaded **per schema and page** (default
 *   schema first) in the background; each page publishes an updated context so
 *   completion improves without blocking the editor.
 * - Either source may fail without blocking input.
 */
export function useSqlSchema() {
  const cache = new Map<string, CacheEntry>()

  async function load(datasourceId: string, onUpdate?: Update): Promise<SqlSchemaContext | null> {
    const cached = cache.get(datasourceId)
    if (cached && Date.now() - cached.at < cached.ttl) return cached.value

    const [detail, tablesResult, schemasResult, firstPageResult] = await Promise.allSettled([
      dsApi.getDetail(datasourceId),
      mcpApi.readResource(`db://${datasourceId}/tables`),
      mcpApi.readResource(`db://${datasourceId}/schemas`),
      dsApi.getSchema(datasourceId, { limit: SCHEMA_PAGE_LIMIT }),
    ])

    if (
      detail.status === 'rejected' &&
      tablesResult.status === 'rejected' &&
      schemasResult.status === 'rejected' &&
      firstPageResult.status === 'rejected'
    ) {
      cache.set(datasourceId, { at: Date.now(), ttl: FAILURE_TTL, value: null })
      return null
    }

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

    let firstPage: DataSourceSchema | null = null
    let defaultSchema: string | undefined
    if (firstPageResult.status === 'fulfilled') {
      firstPage = firstPageResult.value
      defaultSchema = firstPage.schema
      for (const table of firstPage.tables) {
        addTable(
          firstPage.schema,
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

    const schemas = collectSchemas(schemasResult, map, defaultSchema)
    if (schemas.length > MAX_COMPLETION_SCHEMAS) truncated = true

    const snapshot = (): SqlSchemaContext => ({
      dbType,
      schema: Object.keys(map).length > 0 ? cloneMap(map) : null,
      defaultSchema,
      truncated,
    })

    const initial = snapshot()
    onUpdate?.(initial)

    void (async () => {
      const targets = schemas.slice(0, MAX_COMPLETION_SCHEMAS)
      for (const schemaName of targets) {
        if (count >= MAX_COMPLETION_TABLES) {
          truncated = true
          break
        }
        let cursor: string | undefined
        if (schemaName === defaultSchema && firstPage) {
          if (!firstPage.truncated) continue
          cursor = firstPage.next_cursor ?? undefined
        }
        let pages = 0
        while (pages < MAX_PAGES_PER_SCHEMA && count < MAX_COMPLETION_TABLES) {
          let page: DataSourceSchema
          try {
            page = await dsApi.getSchema(datasourceId, {
              schema: schemaName,
              limit: SCHEMA_PAGE_LIMIT,
              cursor,
            })
          } catch {
            break
          }
          for (const table of page.tables) {
            if (count >= MAX_COMPLETION_TABLES) {
              truncated = true
              break
            }
            const bucket = (map[page.schema] ??= {})
            if (!bucket[table.name]) count += 1
            bucket[table.name] = table.columns.map((column) => column.name)
          }
          pages += 1
          onUpdate?.(snapshot())
          if (count >= MAX_COMPLETION_TABLES) {
            truncated = true
            break
          }
          if (!page.truncated) break
          if (!page.next_cursor || pages >= MAX_PAGES_PER_SCHEMA) {
            truncated = true
            break
          }
          cursor = page.next_cursor
        }
      }

      const final = snapshot()
      cache.set(datasourceId, { at: Date.now(), ttl: SUCCESS_TTL, value: final })
      onUpdate?.(final)
    })()

    return initial
  }

  function clear() {
    cache.clear()
  }

  return { load, clear }
}

function cloneMap(map: SqlSchemaMap): SqlSchemaMap {
  const copy: SqlSchemaMap = {}
  for (const [schema, tables] of Object.entries(map)) copy[schema] = { ...tables }
  return copy
}

function collectSchemas(
  result: PromiseSettledResult<{ text: string }>,
  map: SqlSchemaMap,
  defaultSchema?: string,
): string[] {
  const found: string[] = []
  if (result.status === 'fulfilled') {
    try {
      const parsed = JSON.parse(result.value.text) as { schemas?: unknown }
      if (Array.isArray(parsed.schemas)) {
        for (const value of parsed.schemas) {
          if (typeof value === 'string' && value && !found.includes(value)) found.push(value)
        }
      }
    } catch {
      /* fall back to map keys */
    }
  }
  for (const schema of Object.keys(map)) {
    if (!found.includes(schema)) found.push(schema)
  }
  const ordered = defaultSchema
    ? [defaultSchema, ...found.filter((schema) => schema !== defaultSchema)]
    : found
  return [...new Set(ordered)]
}
