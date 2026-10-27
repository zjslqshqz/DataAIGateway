import { computed, ref, watch, type ComputedRef, type Ref } from 'vue'
import { errorMessage } from '@/utils/errorMessage'

/**
 * 列表页分页 / 加载 / 错误态 composable（`docs/dev-plan-v3.md` §2.2 FE1 沉淀）。
 *
 * 统一 `AppListPage` 列表页的分页协议（`docs/interfaces.md` §2）：
 * `page` / `page_size` / `sort_by` / `order` 进、`{ items, total }` 出；翻页、改页大小
 * 与排序变化自动重新拉取（排序变化回到第 1 页）；
 * 失败时 `error` 非空，页面绑 `:error` + `@retry` 即可获得可重试的错误态（FE2）。
 */

/** 分页响应（契约 §2 envelope 的 `{items,total}` 子集）。 */
export interface TablePage<T> {
  items: T[]
  total: number
}

/** 服务端排序方向（契约 §2.1：`asc` | `desc`，缺省 `desc`）。 */
export type SortOrder = 'asc' | 'desc'

/** 列表请求的排序参数；`sort_by` 缺省即后端默认顺序。 */
export interface SortState {
  sort_by?: string
  order?: SortOrder
}

/** 解析 antd `sorter`（`{ field, columnKey, order }`）为契约参数（§2.1）。 */
export function parseSorter(sorter: unknown): SortState {
  const raw = Array.isArray(sorter) ? sorter[0] : sorter
  const s = (raw ?? {}) as {
    field?: string | string[]
    columnKey?: string
    order?: 'ascend' | 'descend' | null
  }
  if (!s.order) return {}
  const field = Array.isArray(s.field) ? s.field[0] : s.field
  const column = s.columnKey ?? field
  if (!column) return {}
  return { sort_by: column, order: s.order === 'ascend' ? 'asc' : 'desc' }
}

/** 非 `useTableQuery` 列表页（store 驱动）复用的排序状态。 */
export function useServerSort() {
  const sort = ref<SortState>({})
  /** 更新排序；返回 true 表示排序键/方向变了，调用方应回到第 1 页并重拉。 */
  function applySorter(sorter: unknown): boolean {
    const next = parseSorter(sorter)
    const changed = next.sort_by !== sort.value.sort_by || next.order !== sort.value.order
    sort.value = next
    return changed
  }
  return { sort, applySorter }
}

export interface UseTableQueryOptions<T> {
  /** 按分页 + 排序参数拉取一页数据；失败时抛出，由 composable 收拢为 `error`。 */
  fetch: (params: {
    page: number
    page_size: number
    sort_by?: string
    order?: SortOrder
  }) => Promise<TablePage<T>>
  /** 初始页大小，默认 20（契约 §2 默认值）。 */
  pageSize?: number
  /** 是否挂载即拉取，默认 true。 */
  immediate?: boolean
}

/** 服务端分页：状态 + antd 表格分页配置 + 翻页回调三件套。 */
export function useTableQuery<T>(options: UseTableQueryOptions<T>) {
  const page = ref(1)
  const pageSize = ref(options.pageSize ?? 20)
  const sort = ref<SortState>({})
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
      const params: {
        page: number
        page_size: number
        sort_by?: string
        order?: SortOrder
      } = { page: page.value, page_size: pageSize.value }
      if (sort.value.sort_by) {
        params.sort_by = sort.value.sort_by
        params.order = sort.value.order ?? 'desc'
      }
      const res = await options.fetch(params)
      rows.value = res.items
      total.value = res.total
    } catch (e) {
      // 保留上一次成功数据，错误态 + 重试按钮负责可感知与可恢复（FE2）
      error.value = errorMessage(e)
    } finally {
      loading.value = false
    }
  }

  /**
   * `<a-table>` 的 change 回调：翻页 / 改页大小 / 排序变化都重新拉取。
   * 排序变化时回到第 1 页，避免停在超出新结果集的页码。
   */
  function onTableChange(pagination: unknown, _filters?: unknown, sorter?: unknown) {
    const p = pagination as { current: number; pageSize: number }
    const nextSort = parseSorter(sorter)
    const sortChanged = nextSort.sort_by !== sort.value.sort_by || nextSort.order !== sort.value.order
    const pagingChanged = p.current !== page.value || p.pageSize !== pageSize.value
    sort.value = nextSort
    page.value = sortChanged ? 1 : p.current
    pageSize.value = p.pageSize
    if (sortChanged || pagingChanged) return load()
  }

  if (options.immediate !== false) void load()

  return {
    rows,
    page,
    pageSize,
    sort,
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
 * 列排序比较器：仅用于**客户端排序**页面（roles / tool-policies / mcp-external
 * 等一次性拉全的列表）。分页由后端驱动的页面（users / tenants / datasource /
 * audit）一律用 `sorter: true` 走服务端排序（契约 §2.1），不要再用这些比较器。
 */
/** 取某一行的字段值；行类型由各页面决定，这里只按 key 读。 */
function field(row: unknown, key: string): unknown {
  return (row as Record<string, unknown> | null | undefined)?.[key]
}

/** 字符串列：按 `localeCompare`，空值当空串处理。 */
export function byString(key: string) {
  return (a: unknown, b: unknown) =>
    String(field(a, key) ?? '').localeCompare(String(field(b, key) ?? ''), 'zh-Hans-CN')
}

/** 数值列：非数值排最后。 */
export function byNumber(key: string) {
  return (a: unknown, b: unknown) => {
    const x = field(a, key)
    const y = field(b, key)
    if (typeof x !== 'number') return typeof y === 'number' ? 1 : 0
    if (typeof y !== 'number') return -1
    return x - y
  }
}

/** 时间列：按时间戳比较，解析失败的排最后。 */
export function byDate(key: string) {
  return (a: unknown, b: unknown) => {
    const x = Date.parse(String(field(a, key) ?? ''))
    const y = Date.parse(String(field(b, key) ?? ''))
    if (Number.isNaN(x)) return Number.isNaN(y) ? 0 : 1
    if (Number.isNaN(y)) return -1
    return x - y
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
