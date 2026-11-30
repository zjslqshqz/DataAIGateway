/**
 * SQL 执行历史（P3）：只存浏览器 `localStorage`，按
 * `(tenant, username, datasource)` 隔离，最多保留最近 50 条。
 *
 * 不落后端、不进审计（实际执行仍由工具调用审计覆盖）；条目含成功/失败标记，
 * 复用只把 SQL 文本载入编辑器，不自动执行。
 */
export interface SqlHistoryEntry {
  id: string
  sql: string
  tool: string
  at: number
  ok: boolean
}

export interface SqlHistoryScope {
  tenantId?: string
  username?: string
}

export const SQL_HISTORY_LIMIT = 50
const MAX_SQL_LENGTH = 32 * 1024
const KEY_PREFIX = 'dai.sqlHistory.v1'

export function sqlHistoryKey(scope: SqlHistoryScope, datasourceId: string): string {
  return `${KEY_PREFIX}:${scope.tenantId ?? ''}:${scope.username ?? ''}:${datasourceId}`
}

export function listSqlHistory(scope: SqlHistoryScope, datasourceId: string): SqlHistoryEntry[] {
  try {
    const raw = localStorage.getItem(sqlHistoryKey(scope, datasourceId))
    if (!raw) return []
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed)
      ? (parsed as SqlHistoryEntry[]).filter(
          (entry) =>
            entry &&
            typeof entry.sql === 'string' &&
            typeof entry.tool === 'string' &&
            typeof entry.at === 'number',
        )
      : []
  } catch {
    return []
  }
}

/** Record one execution; identical `(tool, sql)` moves to the top. */
export function recordSqlHistory(
  scope: SqlHistoryScope,
  datasourceId: string,
  entry: { sql: string; tool: string; ok: boolean },
): SqlHistoryEntry | null {
  const sql = entry.sql.trim()
  if (!sql || sql.length > MAX_SQL_LENGTH) return null
  const previous = listSqlHistory(scope, datasourceId).filter(
    (item) => !(item.sql === sql && item.tool === entry.tool),
  )
  const record: SqlHistoryEntry = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    sql,
    tool: entry.tool,
    at: Date.now(),
    ok: entry.ok,
  }
  localStorage.setItem(
    sqlHistoryKey(scope, datasourceId),
    JSON.stringify([record, ...previous].slice(0, SQL_HISTORY_LIMIT)),
  )
  return record
}

export function clearSqlHistory(scope: SqlHistoryScope, datasourceId: string): void {
  localStorage.removeItem(sqlHistoryKey(scope, datasourceId))
}
