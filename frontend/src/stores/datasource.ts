import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as dsApi from '@/api/datasource'
import { errorMessage } from '@/utils/errorMessage'
import type { DataSource, DataSourcePayload, DataSourceStatus } from '@/types/datasource'

export const useDataSourceStore = defineStore('datasource', () => {
  const list = ref<DataSource[]>([])
  const total = ref(0)
  const loading = ref(false)
  const current = ref<DataSource | null>(null)
  /** 最近一次列表拉取错误；空 = 正常（页面绑 :error 展示，FE2）。 */
  const error = ref('')

  async function fetchList(params?: dsApi.DataSourceQuery) {
    loading.value = true
    error.value = ''
    try {
      const res = await dsApi.list(params)
      list.value = res.items
      total.value = res.total
    } catch (e) {
      error.value = errorMessage(e)
      throw e
    } finally {
      loading.value = false
    }
  }

  async function create(data: DataSourcePayload) {
    const res = await dsApi.create(data)
    return res
  }

  async function update(id: string, data: DataSourcePayload) {
    const res = await dsApi.update(id, data)
    return res
  }

  async function remove(id: string) {
    await dsApi.remove(id)
  }

  async function toggleStatus(item: DataSource) {
    const next: DataSourceStatus = item.status === 'enabled' ? 'disabled' : 'enabled'
    await dsApi.setStatus(item.id, next)
    item.status = next
  }

  return { list, total, loading, error, current, fetchList, create, update, remove, toggleStatus }
})
