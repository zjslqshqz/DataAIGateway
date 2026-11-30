/**
 * SQL 草稿多标签（P3）：本地 `localStorage`，按
 * `(tenant, username, datasource)` 隔离，最多 10 个标签。
 *
 * 仅保存草稿文本与活动页；执行历史 / 审计另有通道。草稿不加密，与既有调用模板一致。
 */
export interface SqlTab {
  id: string
  title: string
  sql: string
  updatedAt: number
}

export interface SqlTabsSnapshot {
  tabs: SqlTab[]
  activeId: string
}

export const SQL_TABS_LIMIT = 10
const KEY_PREFIX = 'dai.sqlTabs.v1'

export interface SqlTabsScope {
  tenantId?: string
  username?: string
}

export function sqlTabsKey(scope: SqlTabsScope, datasourceId: string): string {
  return `${KEY_PREFIX}:${scope.tenantId ?? ''}:${scope.username ?? ''}:${datasourceId}`
}

export function newSqlTab(existing: SqlTab[]): SqlTab {
  return {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    title: nextSqlTabTitle(existing),
    sql: '',
    updatedAt: Date.now(),
  }
}

export function nextSqlTabTitle(tabs: SqlTab[]): string {
  let max = 0
  for (const tab of tabs) {
    const match = /^SQL (\d+)$/.exec(tab.title)
    if (match) max = Math.max(max, Number(match[1]))
  }
  return `SQL ${max + 1}`
}

export function loadSqlTabs(scope: SqlTabsScope, datasourceId: string): SqlTabsSnapshot {
  try {
    const raw = localStorage.getItem(sqlTabsKey(scope, datasourceId))
    if (raw) {
      const parsed = JSON.parse(raw) as { tabs?: unknown; activeId?: unknown }
      if (Array.isArray(parsed.tabs)) {
        const tabs = parsed.tabs
          .filter(
            (tab): tab is SqlTab =>
              !!tab &&
              typeof (tab as SqlTab).id === 'string' &&
              typeof (tab as SqlTab).title === 'string' &&
              typeof (tab as SqlTab).sql === 'string',
          )
          .slice(0, SQL_TABS_LIMIT)
        if (tabs.length > 0) {
          const activeId =
            typeof parsed.activeId === 'string' && tabs.some((tab) => tab.id === parsed.activeId)
              ? parsed.activeId
              : tabs[0].id
          return { tabs, activeId }
        }
      }
    }
  } catch {
    /* fall through to a fresh tab */
  }
  const tab = newSqlTab([])
  return { tabs: [tab], activeId: tab.id }
}

export function saveSqlTabs(
  scope: SqlTabsScope,
  datasourceId: string,
  tabs: SqlTab[],
  activeId: string,
): void {
  try {
    localStorage.setItem(
      sqlTabsKey(scope, datasourceId),
      JSON.stringify({ tabs: tabs.slice(0, SQL_TABS_LIMIT), activeId }),
    )
  } catch {
    /* quota / private mode: drafts stay in memory */
  }
}

/** Trim/collapse/limit a user-entered tab title; blank falls back. */
export function normalizeSqlTabTitle(value: string, fallback: string): string {
  const title = value.trim().replace(/\s+/g, ' ').slice(0, 40)
  return title || fallback
}

/** Move `sourceId` to the position of `targetId` (no-op on invalid ids). */
export function moveSqlTab(tabs: SqlTab[], sourceId: string, targetId: string): SqlTab[] {
  const from = tabs.findIndex((tab) => tab.id === sourceId)
  const to = tabs.findIndex((tab) => tab.id === targetId)
  if (from < 0 || to < 0 || from === to) return tabs
  const next = [...tabs]
  const [moved] = next.splice(from, 1)
  next.splice(to, 0, moved)
  return next
}
