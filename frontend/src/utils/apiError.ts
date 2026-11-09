import type { AxiosError } from 'axios'

import type { ApiErrorDetail, ApiErrorPayload } from '@/types/api'

interface ErrorBody {
  data?: ApiErrorPayload
}

/** §45: read `data.error` from a rejected HTTP response, if present. */
export function apiErrorDetail(error: unknown): ApiErrorDetail | undefined {
  const body = (error as AxiosError<ErrorBody> | undefined)?.response?.data
  return body?.data?.error
}

/** Stable business code (`sql_rejected` / `forbidden` / ...), if present. */
export function apiErrorCode(error: unknown): string | undefined {
  return apiErrorDetail(error)?.code
}
