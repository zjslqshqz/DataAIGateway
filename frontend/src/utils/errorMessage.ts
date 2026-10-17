import type { AxiosError } from 'axios'

/**
 * 从响应拦截器透传的错误里取可读信息（FE2）：服务端 message 优先，其次 Error
 * message，最后 String()。拦截器保持原错误对象（AxiosError）抛出——
 * utils/mcpErrors.ts 的 HTTP 码分类依赖 response/code 字段——这里只负责
 * 展示层的文案提取。
 */
export function errorMessage(error: unknown): string {
  const body = (error as AxiosError<{ message?: string }> | undefined)?.response?.data?.message
  if (typeof body === 'string' && body) return body
  if (error instanceof Error && error.message) return error.message
  return String(error)
}
