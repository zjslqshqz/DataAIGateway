import type { TagProps } from 'ant-design-vue'

/**
 * 审计状态与后端 `platform_gateway::middleware::audit::status` 一一对应。
 *
 * 后端写入的取值是 `ok` / `error` / `rejected`（见 `status::OK` 等常量）。
 * 前端此前用 `success` 判断，导致「成功」记录被判为失败且筛不出来，故把
 * 取值、配色、文案集中到这里，供审计页与仪表盘共用，避免两处再次漂移。
 */
export interface AuditStatusMeta {
  value: string
  /** i18n key，对应 locales 的 `audit.*`。 */
  labelKey: string
  color: TagProps['color']
}

export const AUDIT_STATUSES: AuditStatusMeta[] = [
  { value: 'ok', labelKey: 'audit.statusOk', color: 'green' },
  { value: 'rejected', labelKey: 'audit.statusRejected', color: 'orange' },
  { value: 'error', labelKey: 'audit.statusError', color: 'red' },
]

function metaOf(status: string): AuditStatusMeta | undefined {
  return AUDIT_STATUSES.find((s) => s.value === status)
}

/** 标签配色；未知状态回退到默认色。 */
export function auditStatusColor(status: string): TagProps['color'] {
  return metaOf(status)?.color ?? 'default'
}

/** 文案的 i18n key；未知状态回退为原值，`$t` 会原样输出。 */
export function auditStatusLabelKey(status: string): string {
  return metaOf(status)?.labelKey ?? status
}
