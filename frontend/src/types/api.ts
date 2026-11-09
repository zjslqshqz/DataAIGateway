/** 管理 API 统一响应格式：{ code, data, message }（见规格书 BE-10） */
export interface ApiResponse<T = unknown> {
  code: number
  data: T
  message: string
}

/** §45 结构化错误（HTTP 失败响应的 `data.error`） */
export interface ApiErrorDetail {
  code: string
  message: string
  retryable: boolean
  details: Record<string, unknown>
}

export interface ApiErrorPayload {
  error: ApiErrorDetail
  retry_after_secs?: number | null
  quota_remaining?: number | null
  reset_at?: string | null
}

/** 分页结果包装 */
export interface PageResult<T = unknown> {
  items: T[]
  total: number
  page: number
  page_size: number
}
