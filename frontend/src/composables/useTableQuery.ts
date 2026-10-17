import { computed, ref, watch, type ComputedRef, type Ref } from 'vue'
import { errorMessage } from '@/utils/errorMessage'

/**
 * 列表页分页 / 加载 / 错误态 composable（`docs/dev-plan-v3.md` §2.2 FE1 沉淀）。
 *
 * 统一 `AppListPage` 列表页的分页协议（`docs/interfaces.md` §2）：
 * `page` / `page_size` 进、`{ items, total }` 出；翻页与改页大小自动重新拉取；
 * 失败时 `error` 非空，页面绑 `:error` + `@retry` 即可获得可重试的错误态（FE2）。
 */

/** 分页响应（契约 §2 envelope 的 `{items,total}` 子集）。 */
export interface TablePage<T> {
  items: T[]
  total: number
}

export interface UseTableQueryOptions<T> {
  /** 按 `page` / `page_size` 拉取一页数据；失败时抛出，由 composable 收拢为 `error`。 */
  fetch: (params: { page: number; page_size: number }) => Promise<TablePage<T>>
  /** 初始页大小，默认 20（契约 §2 默认值）。 */
  pageSize?: number
  /** 是否挂载即拉取，默认 true。 */
  immediate?: boolean
}

/** 服务端分页：状态 + antd 表格分页配置 + 翻页回调三件套。 */
export function useTableQuery<T>(options: UseTableQueryOptions<T>) {
  const page = ref(1)
  const pageSize = ref(options.pageSize ?? 20)
  const rows = ref<T[]>([])
  const total = ref(0)
  const loading = ref(false)
  const error = ref('')

  /** 传给 `<AppListPage :pagination>` 的 antd 表格分页配置。 */
  const pagination = computed(() => ({
    current: page.value,
    pageSize: pageSize.value,
    total: total.value,
    showSizeChanger: true,
    showTotal: (n: number) => `${n}`,
  }))

  async function load() {
    loading.value = true
    error.value = ''
    try {
      const res = await options.fetch({ page: page.value, page_size: pageSize.value })
      rows.value = res.items
      total.value = res.total
    } catch (e) {
      // 保留上一次成功数据，错误态 + 重试按钮负责可感知与可恢复（FE2）
      error.value = errorMessage(e)
    } finally {
      loading.value = false
    }
  }

  /** `<a-table>` 翻页 / 改页大小：同步状态后重新拉取。 */
  function onTableChange(pagination: unknown) {
    const p = pagination as { current: number; pageSize: number }
    page.value = p.current
    pageSize.value = p.pageSize
    return load()
  }

  if (options.immediate !== false) void load()

  return {
    rows,
    page,
    pageSize,
    total,
    loading,
    error,
    pagination,
    load,
    reload: load,
    onTableChange,
  }
}

/**
 * 客户端分页：数据一次性拉全（后端未提供分页参数的有界列表，如外部 MCP 目标），
 * 由 antd 表格在内存里翻页；行数变化时把当前页夹回有效范围，避免停在空页。
 */
export function useClientPagination<T>(rows: Ref<readonly T[]> | ComputedRef<readonly T[]>, pageSize = 20) {
  const current = ref(1)

  watch(rows, () => {
    const maxPage = Math.max(1, Math.ceil(rows.value.length / pageSize))
    if (current.value > maxPage) current.value = maxPage
  })

  const pagination = computed(() => ({
    current: current.value,
    pageSize,
    total: rows.value.length,
    showSizeChanger: true,
    showTotal: (n: number) => `${n}`,
  }))

  /** 仅同步当前页，不重新拉取（数据已在内存）。 */
  function onTableChange(pagination: unknown) {
    current.value = (pagination as { current: number }).current
  }

  return { pagination, onTableChange }
}
