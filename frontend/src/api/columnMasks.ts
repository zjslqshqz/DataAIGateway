import { request } from './request'

/** 见 docs/interfaces.md §25：按列名掩码，整体替换。 */
export type MaskStrategy = 'full' | 'partial' | 'null'

export interface ColumnMask {
  column: string
  strategy: MaskStrategy
}

/** `POST /datasources/{id}/column-masks/preview` 的响应（§25.8）。 */
export interface MaskPreview {
  column: string
  strategy: MaskStrategy
  masked: string | null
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

/** 单值试算（§25.8）：纯函数，不读数据源；`strategy` 可传未保存的策略。 */
export function preview(sourceId: string, body: { column: string; value: string; strategy?: MaskStrategy }) {
  return request<MaskPreview>({
    url: `/datasources/${sourceId}/column-masks/preview`,
    method: 'post',
    data: body,
  })
}
