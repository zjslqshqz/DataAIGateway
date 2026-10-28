export interface AuditLog {
  id: number
  tenant_id: string
  user_id?: string
  tool_name: string
  datasource_id?: string
  params?: unknown
  result_rows?: number
  duration_ms?: number
  status: string
  /** `users.username`（本租户解析）；查不到 / 已删用户为 null（§19.4 #3）。 */
  username?: string | null
  /** 失败原因（仅 error / denied / rejected）；ok 恒为 null。 */
  error_reason?: string | null
  created_at: string
}
