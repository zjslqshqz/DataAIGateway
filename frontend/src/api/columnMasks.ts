import { request } from './request'

/** 见 docs/interfaces.md §25：按列名掩码，整体替换。 */
export type MaskStrategy = 'full' | 'partial' | 'null'

export interface ColumnMask {
  column: string
  strategy: MaskStrategy
}

export function list(sourceId: string) {
  return request<{ items: ColumnMask[] }>({
    url: `/datasources/${sourceId}/column-masks`,
    method: 'get',
  })
}

export function replace(sourceId: string, masks: ColumnMask[]) {
  return request<{ items: ColumnMask[] }>({
    url: `/datasources/${sourceId}/column-masks`,
    method: 'put',
    data: { masks },
  })
}
