import { request } from './request'
import type { ColumnMask, MaskStrategy } from './columnMasks'

/** §55: rule-based mask suggestions. */
export type SuggestionConfidence = 'high' | 'medium'

export interface MaskSuggestionOccurrence {
  schema: string
  table: string
  data_type: string
  comment: string | null
}

export interface MaskSuggestion {
  column: string
  occurrences: MaskSuggestionOccurrence[]
  suggested_strategy: MaskStrategy
  current_strategy: MaskStrategy | null
  confidence: SuggestionConfidence
  source: 'rule'
  reason: string
  conflict: boolean
}

/** 大库扫描 + 可选 AI 会超过全局 30s；该接口单独放宽（可用 VITE_MASK_SUGGEST_TIMEOUT_MS 覆盖）。 */
const SUGGEST_TIMEOUT_MS = Number(import.meta.env.VITE_MASK_SUGGEST_TIMEOUT_MS ?? 120_000)

export function suggest(
  sourceId: string,
  body: { schemas?: string[]; tables?: string[]; use_ai?: boolean } = {},
) {
  return request<{ items: MaskSuggestion[]; truncated: boolean; ai_error: string | null }>({
    url: `/datasources/${sourceId}/mask-suggestions`,
    method: 'post',
    data: body,
    timeout: SUGGEST_TIMEOUT_MS,
  })
}

export function apply(sourceId: string, items: { column: string; strategy: MaskStrategy }[]) {
  return request<{ items: ColumnMask[] }>({
    url: `/datasources/${sourceId}/mask-suggestions/apply`,
    method: 'post',
    data: { items },
  })
}
