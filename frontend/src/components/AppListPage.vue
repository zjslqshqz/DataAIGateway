<template>
  <PageContainer :title="title">
    <template #extra>
      <slot name="extra" />
    </template>

    <a-card :bordered="false" class="list-card">
      <div v-if="$slots.filters" class="list-filters">
        <slot name="filters" />
      </div>

      <slot name="prepend" />

      <a-result
        v-if="error"
        class="list-error"
        status="error"
        :title="$t('error.loadFailed')"
        :sub-title="error"
      >
        <template #extra>
          <a-button type="primary" @click="onRetry">{{ $t('common.retry') }}</a-button>
        </template>
      </a-result>

      <a-table
        v-else
        :data-source="dataSource"
        :loading="loading"
        :row-key="rowKey"
        :pagination="pagination"
        :size="size"
        :row-selection="rowSelection"
        :scroll="tableScroll"
        @change="onChange"
      >
        <slot />
        <template v-if="$slots.expandedRowRender" #expandedRowRender="{ record }">
          <slot name="expandedRowRender" :record="record" />
        </template>
        <template #emptyText>
          <slot name="empty">{{ emptyText || $t('common.empty') }}</slot>
        </template>
      </a-table>

      <slot name="append" />
    </a-card>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import PageContainer from '@/layout/PageContainer.vue'
import type { TableProps } from 'ant-design-vue/es/table'

/**
 * 列表页外壳（`docs/interfaces.md` §16.3）：筛选栏 + 表格 + 分页 + 空态/错误态。
 *
 * 页面通过默认插槽放 `<a-table-column>`，用 `#filters` 放筛选表单、`#extra` 放
 * 右上角操作、`#prepend`/`#append` 放表格前后的补充内容、`#empty` 覆盖空态文案。
 * **新列表页不得再各写一套**。
 */
const props = withDefaults(
  defineProps<{
    title?: string
    dataSource: TableProps['dataSource']
    loading?: boolean
    /**
     * 出错时以错误态（`a-result` + 重试按钮）替换表格，与「无数据」空态明确
     * 区分（FE2）；重试通过 `@retry` 事件交回页面重新拉取。
     */
    error?: string
    rowKey?: string
    pagination?: TableProps['pagination']
    size?: 'small' | 'middle' | 'large'
    emptyText?: string
    /** 透传给 `<a-table>` 的行选择配置（批量操作页用；含 selectedRowKeys / onChange）。 */
    rowSelection?: TableProps['rowSelection']
    /** 横向滚动：默认 `'max-content'`，列多时不被挤压（E4 响应式）；传 `''` 可关闭。 */
    scrollX?: string
  }>(),
  {
    title: '',
    loading: false,
    error: '',
    rowKey: 'id',
    pagination: false,
    size: 'middle',
    emptyText: '',
    rowSelection: undefined,
    scrollX: 'max-content',
  },
)

const emit = defineEmits<{
  (e: 'change', pagination: unknown, filters: unknown, sorter: unknown): void
  (e: 'retry'): void
}>()

/**
 * 表格在一个屏幕内滚动：表体高度按视口计算，表头固定；
 * 这样分页器始终可见，不需要整页滚到底才能翻页。
 */
const tableScroll = computed(() => {
  const y = 'max(240px, calc(100vh - 356px))'
  return props.scrollX ? { x: props.scrollX, y } : { y }
})

/**
 * 透传 antd 表格的 `change(pagination, filters, sorter)` 三件套。
 * 排序目前在表格内部完成（后端无排序参数），但 sorter 仍要透出，
 * 供页面做埋点或后续切服务端排序（FE1）。
 */
function onChange(pagination: unknown, filters: unknown, sorter: unknown) {
  emit('change', pagination, filters, sorter)
}

/** 错误态「重试」：由页面重新拉取（FE2）。 */
function onRetry() {
  emit('retry')
}
</script>

<style scoped>
.list-card {
  border-radius: var(--app-radius-lg);
  box-shadow: var(--app-shadow-sm);
}

.list-error {
  padding: 24px 0;
}

.list-filters {
  margin-bottom: 16px;
}
</style>
