import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as auditApi from '@/api/audit'
import type { AuditLog } from '@/types/audit'

export const useAuditStore = defineStore('audit', () => {
  const list = ref<AuditLog[]>([])
  const total = ref(0)
  const loading = ref(false)

  async function fetchList(params: auditApi.AuditQuery) {
    loading.value = true
    try {
      const res = await auditApi.query(params)
      list.value = res.items
      total.value = res.total
    } finally {
      loading.value = false
    }
  }

  return { list, total, loading, fetchList }
})
