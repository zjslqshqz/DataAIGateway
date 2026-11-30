import { reactive, ref } from 'vue'
import * as dsApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import type { DataSourceType } from '@/types/datasource'
import type { DataSourceSchema, SqlSchemaContext, SqlSchemaMap } from '@/types/sql'
import { referencedTables, type TableRef } from '@/utils/sqlTables'

/** Column metadata cache lifetime (server also caches §52 for 300s). */
const SUCCESS_TTL = 5 * 60_000
const FAILURE_TTL = 60_000
/** Global cap on table names injected into CodeMirror's completion source. */
export const MAX_COMPLETION_TABLES = 2000
/** §52 allows at most 200 tables per page and 100 `tables=` filters. */
export const SCHEMA_PAGE_LIMIT = 200
const MAX_TABLES_PER_REQUEST = 100

interface ResolvedRef {
  schema: string
  table: string
}

interface TableInfo {
  schema?: string | null
  name?: string
}

interface LoadedState {
  datasourceId: string
  dbType: DataSourceType
  map: SqlSchemaMap
  count: number
  defaultSchema?: string
  truncated: boolean
  /** Columns already requested successfully (or found in the initial page). */
  attempted: Set<string>
  pending: Set<string>
}

interface CacheEntry {
  at: number
  ttl: number
  state: LoadedState | null
}

interface ColumnProgress {
  loading: boolean
  pending: number
}

/**
 * Per-component cache, so a logout / account switch in the same tab cannot
 * reuse another user's schema.
 *
 * Table names are loaded once from `db://<ds>/tables` (all schemas, cheap).
 * Columns are fetched **on demand** for the tables referenced by FROM / JOIN:
 * `requestColumns(sql)` groups them by schema and calls §52 with `tables=`.
 * Each response updates the context so completion improves without blocking the
 * editor; `progress` exposes the number of tables still being loaded.
 */
export function useSqlSchema() {
  const cache = new Map<string, CacheEntry>()
  const context = ref<SqlSchemaContext | null>(null)
  const progress = reactive<ColumnProgress>({ loading: false, pending: 0 })
  let activeId: string | null = null
  let activeState: LoadedState | null = null

  function snapshot(state: LoadedState): SqlSchemaContext {
    return {
      dbType: state.dbType,
      schema: Object.keys(state.map).length > 0 ? cloneMap(state.map) : null,
      defaultSchema: state.defaultSchema,
      truncated: state.truncated,
    }
  }

  async function open(datasourceId: string): Promise<SqlSchemaContext | null> {
    activeId = datasourceId
    activeState = null
    context.value = null
    progress.loading = false
    progress.pending = 0

    const cached = cache.get(datasourceId)
    if (cached && Date.now() - cached.at < cached.ttl) {
      if (!cached.state) return null
      cached.state.pending.clear()
      activeState = cached.state
      context.value = snapshot(cached.state)
      return context.value
    }

    const [detail, tablesResult, schemasResult, defaultPageResult] = await Promise.allSettled([
      dsApi.getDetail(datasourceId),
      mcpApi.readResource(`db://${datasourceId}/tables`),
      mcpApi.readResource(`db://${datasourceId}/schemas`),
      dsApi.getSchema(datasourceId, { limit: 1 }),
    ])
    if (activeId !== datasourceId) return null

    if (
      detail.status === 'rejected' &&
      tablesResult.status === 'rejected' &&
      schemasResult.status === 'rejected' &&
      defaultPageResult.status === 'rejected'
    ) {
      cache.set(datasourceId, { at: Date.now(), ttl: FAILURE_TTL, state: null })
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
      if (!bucket[name]) count += 1
      if (!bucket[name] || columns.length > 0) bucket[name] = columns
    }

    let defaultSchema: string | undefined
    if (defaultPageResult.status === 'fulfilled') {
      const page = defaultPageResult.value
      defaultSchema = page.schema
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

    if (!defaultSchema) {
      defaultSchema = pickDefaultSchema(parseSchemas(schemasResult), Object.keys(map))
    }

    const state: LoadedState = {
      datasourceId,
      dbType,
      map,
      count,
      defaultSchema,
      truncated,
      attempted: new Set(),
      pending: new Set(),
    }
    cache.set(datasourceId, { at: Date.now(), ttl: SUCCESS_TTL, state })
    activeState = state
    context.value = snapshot(state)
    return context.value
  }

  /** Fetch columns only for tables referenced by FROM / JOIN in `sql`. */
  function requestColumns(sql: string) {
    const state = activeState
    if (!state) return
    const refs = referencedTables(sql)
    if (refs.length === 0) return

    const lookup = buildLookup(state.map)
    const groups = new Map<string, string[]>()
    for (const ref of refs) {
      const resolved = resolveRef(ref, state, lookup)
      if (!resolved) continue
      const key = keyOf(resolved)
      if (state.attempted.has(key) || state.pending.has(key)) continue
      const existing = state.map[resolved.schema]?.[resolved.table]
      if (existing && existing.length > 0) {
        state.attempted.add(key)
        continue
      }
      state.pending.add(key)
      const tables = groups.get(resolved.schema) ?? []
      tables.push(resolved.table)
      groups.set(resolved.schema, tables)
    }
    if (groups.size === 0) return
    syncProgress(state)
    for (const [schemaName, tables] of groups) {
      void loadSchemaColumns(state, schemaName, tables)
    }
  }

  async function loadSchemaColumns(state: LoadedState, schemaName: string, tables: string[]) {
    for (let offset = 0; offset < tables.length; offset += MAX_TABLES_PER_REQUEST) {
      const chunk = tables.slice(offset, offset + MAX_TABLES_PER_REQUEST)
      const keys = chunk.map((table) => `${schemaName}.${table}`.toLowerCase())
      try {
        const page: DataSourceSchema = await dsApi.getSchema(state.datasourceId, {
          schema: schemaName,
          tables: chunk.join(','),
          limit: SCHEMA_PAGE_LIMIT,
        })
        if (activeState === state) {
          for (const table of page.tables) {
            const existing = state.map[page.schema]?.[table.name]
            if (!existing && state.count >= MAX_COMPLETION_TABLES) {
              state.truncated = true
              continue
            }
            const bucket = (state.map[page.schema] ??= {})
            if (!bucket[table.name]) state.count += 1
            bucket[table.name] = table.columns.map((column) => column.name)
          }
        }
        keys.forEach((key) => state.attempted.add(key))
      } catch {
        // Retried on the next edit: keys stay unattempted.
      } finally {
        keys.forEach((key) => state.pending.delete(key))
        if (activeState === state) {
          syncProgress(state)
          context.value = snapshot(state)
        }
      }
    }
  }

  function syncProgress(state: LoadedState) {
    if (activeState !== state) return
    progress.pending = state.pending.size
    progress.loading = state.pending.size > 0
  }

  function clear() {
    activeId = null
    activeState = null
    context.value = null
    progress.loading = false
    progress.pending = 0
  }

  return { context, progress, open, requestColumns, clear }
}

function keyOf(ref: ResolvedRef): string {
  return `${(ref.schema ?? '').toLowerCase()}.${ref.table.toLowerCase()}`
}

function buildLookup(map: SqlSchemaMap): Map<string, Map<string, { schema: string; table: string }>> {
  const lookup = new Map<string, Map<string, { schema: string; table: string }>>()
  for (const [schema, tables] of Object.entries(map)) {
    const byTable = new Map<string, { schema: string; table: string }>()
    for (const table of Object.keys(tables)) {
      byTable.set(table.toLowerCase(), { schema, table })
    }
    lookup.set(schema.toLowerCase(), byTable)
  }
  return lookup
}

function resolveRef(
  ref: TableRef,
  state: LoadedState,
  lookup: Map<string, Map<string, { schema: string; table: string }>>,
): ResolvedRef | null {
  if (ref.schema) {
    const byTable = lookup.get(ref.schema.toLowerCase())
    return byTable?.get(ref.table.toLowerCase()) ?? { schema: ref.schema, table: ref.table }
  }
  const preferred = state.defaultSchema
    ? lookup.get(state.defaultSchema.toLowerCase())?.get(ref.table.toLowerCase())
    : undefined
  if (preferred) return preferred
  for (const byTable of lookup.values()) {
    const hit = byTable.get(ref.table.toLowerCase())
    if (hit) return hit
  }
  // No resource table list (or a brand-new table): ask the default schema.
  if (Object.keys(state.map).length === 0 && state.defaultSchema) {
    return { schema: state.defaultSchema, table: ref.table }
  }
  // Unknown unqualified name (likely a CTE): do not query it.
  return null
}

function parseSchemas(result: PromiseSettledResult<{ text: string }>): string[] {
  if (result.status !== 'fulfilled') return []
  try {
    const parsed = JSON.parse(result.value.text) as { schemas?: unknown }
    if (!Array.isArray(parsed.schemas)) return []
    return parsed.schemas.filter((value): value is string => typeof value === 'string' && !!value)
  } catch {
    return []
  }
}

function pickDefaultSchema(schemas: string[], mapSchemas: string[]): string | undefined {
  const all = [...new Set([...schemas, ...mapSchemas])]
  if (all.includes('public')) return 'public'
  if (all.includes('main')) return 'main'
  return all[0]
}

function cloneMap(map: SqlSchemaMap): SqlSchemaMap {
  const copy: SqlSchemaMap = {}
  for (const [schema, tables] of Object.entries(map)) copy[schema] = { ...tables }
  return copy
}
