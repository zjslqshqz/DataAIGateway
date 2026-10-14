export interface SystemSettings {
  'rate_limit.global_qps'?: number
  'rate_limit.per_datasource_qps'?: number
  'audit.enabled'?: boolean
  'ui.theme'?: string
  [key: string]: unknown
}
