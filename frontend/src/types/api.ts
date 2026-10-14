/** 管理 API 统一响应格式：{ code, data, message }（见规格书 BE-10） */
export interface ApiResponse<T = unknown> {
  code: number
  data: T
  message: string
}

/** 分页结果包装 */
export interface PageResult<T = unknown> {
  items: T[]
  total: number
  page: number
  page_size: number
}
