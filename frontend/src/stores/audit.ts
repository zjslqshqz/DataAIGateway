import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as auditApi from '@/api/audit'
import { errorMessage } from '@/utils/errorMessage'
import type { AuditLog } from '@/types/audit'

export const useAuditStore = defineStore('audit', () => {
  const list = ref<AuditLog[]>([])
  const total = ref(0)
  const loading = ref(false)
  /** 最近一次查询错误；空 = 正常（页面绑 :error 展示，FE2）。 */
  const error = ref('')

  async function fetchList(params: auditApi.AuditQuery) {
    loading.value = true
    error.value = ''
    try {
      const res = await auditApi.query(params)
      list.value = res.items
      total.value = res.total
    } catch (e) {
      error.value = errorMessage(e)
      throw e
    } finally {
      loading.value = false
    }
  }

  return { list, total, loading, error, fetchList }
})
