import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as dsApi from '@/api/datasource'
import type { DataSource, DataSourcePayload, DataSourceStatus } from '@/types/datasource'

export const useDataSourceStore = defineStore('datasource', () => {
  const list = ref<DataSource[]>([])
  const total = ref(0)
  const loading = ref(false)
  const current = ref<DataSource | null>(null)

  async function fetchList(params?: dsApi.DataSourceQuery) {
    loading.value = true
    try {
      const res = await dsApi.list(params)
      list.value = res.items
      total.value = res.total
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

  return { list, total, loading, current, fetchList, create, update, remove, toggleStatus }
})
