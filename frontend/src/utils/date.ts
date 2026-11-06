import { useUserStore } from '@/stores/user'

/** 配置的全局时区；未登录 / 旧响应时回退 UTC。 */
export function displayTimezone(): string {
  return useUserStore().userInfo?.timezone || 'UTC'
}

/**
 * 统一时间展示（interfaces §39.3）：服务端永远返回 UTC RFC3339，前端按
 * 配置时区渲染，避免同一个部署里出现两种时间口径。
 */
export function formatDateTime(value?: string | null): string {
  if (!value) return '-'
  const d = new Date(value)
  if (Number.isNaN(d.getTime())) return value
  return new Intl.DateTimeFormat(undefined, {
    timeZone: displayTimezone(),
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  }).format(d)
}

function offsetMinutes(date: Date, timeZone: string): number {
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone,
    hour12: false,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  }).formatToParts(date)
  const map: Record<string, number> = {}
  for (const part of parts) {
    if (part.type !== 'literal') map[part.type] = Number(part.value)
  }
  const asUtc = Date.UTC(map.year, map.month - 1, map.day, map.hour % 24, map.minute, map.second)
  return (asUtc - date.getTime()) / 60000
}

/** 配置时区下的今天（YYYY-MM-DD）。 */
export function todayInZone(): string {
  return new Intl.DateTimeFormat('en-CA', {
    timeZone: displayTimezone(),
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  }).format(new Date())
}

/** 配置时区下某天 23:59:59.999 对应的 UTC ISO。 */
export function zonedDayEndIso(date: string): string {
  const [year, month, day] = date.split('-').map(Number)
  const next = new Date(Date.UTC(year, month - 1, day + 1))
  const nextDate = next.toISOString().slice(0, 10)
  return new Date(new Date(zonedDayStartIso(nextDate)).getTime() - 1).toISOString()
}

/** 配置时区下某天 00:00 对应的 UTC ISO（用于审计筛选）。 */
export function zonedDayStartIso(date: string): string {
  const [year, month, day] = date.split('-').map(Number)
  const guess = Date.UTC(year, month - 1, day, 0, 0, 0)
  const offset = offsetMinutes(new Date(guess), displayTimezone())
  return new Date(guess - offset * 60000).toISOString()
}
