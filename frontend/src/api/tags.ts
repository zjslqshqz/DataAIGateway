import { request } from './request'

/** 标签登记表条目（interfaces.md §36.2）。 */
export interface TagItem {
  name: string
  datasource_count: number
}

export function listTags() {
  return request<{ items: TagItem[] }>({ url: '/tags', method: 'get' })
}

export function renameTag(name: string, newName: string) {
  return request<TagItem>({
    url: `/tags/${encodeURIComponent(name)}`,
    method: 'put',
    data: { new_name: newName },
  })
}

export function deleteTag(name: string, force = false) {
  return request<{ removed_from: number }>({
    url: `/tags/${encodeURIComponent(name)}`,
    method: 'delete',
    params: force ? { force: true } : undefined,
  })
}
