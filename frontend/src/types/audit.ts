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
  created_at: string
}
