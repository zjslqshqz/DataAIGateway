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

export function suggest(
  sourceId: string,
  body: { schemas?: string[]; tables?: string[]; use_ai?: boolean } = {},
) {
  return request<{ items: MaskSuggestion[]; truncated: boolean; ai_error: string | null }>({
    url: `/datasources/${sourceId}/mask-suggestions`,
    method: 'post',
    data: body,
  })
}

export function apply(sourceId: string, items: { column: string; strategy: MaskStrategy }[]) {
  return request<{ items: ColumnMask[] }>({
    url: `/datasources/${sourceId}/mask-suggestions/apply`,
    method: 'post',
    data: { items },
  })
}
