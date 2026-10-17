<template>
  <PageContainer :title="title">
    <template #extra>
      <slot name="extra" />
    </template>

    <a-alert v-if="error" class="list-alert" type="error" show-icon :message="error" />

    <div v-if="$slots.filters" class="list-filters">
      <slot name="filters" />
    </div>

    <slot name="prepend" />

    <a-table
      :data-source="dataSource"
      :loading="loading"
      :row-key="rowKey"
      :pagination="pagination"
      :size="size"
      :row-selection="rowSelection"
      :scroll="scrollX ? { x: scrollX } : undefined"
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
  </PageContainer>
</template>

<script setup lang="ts">
import PageContainer from '@/layout/PageContainer.vue'

/**
 * 列表页外壳（`docs/interfaces.md` §16.3）：筛选栏 + 表格 + 分页 + 空态/错误态。
 *
 * 页面通过默认插槽放 `<a-table-column>`，用 `#filters` 放筛选表单、`#extra` 放
 * 右上角操作、`#prepend`/`#append` 放表格前后的补充内容、`#empty` 覆盖空态文案。
 * **新列表页不得再各写一套**。
 */
withDefaults(
  defineProps<{
    title?: string
    dataSource: readonly unknown[]
    loading?: boolean
    /** 出错时在表格上方展示错误条（权威错误态）。 */
    error?: string
    rowKey?: string
    pagination?: boolean | Record<string, unknown>
    size?: 'small' | 'middle' | 'large'
    emptyText?: string
    /** 透传给 `<a-table>` 的行选择配置（批量操作页用；含 selectedRowKeys / onChange）。 */
    rowSelection?: Record<string, unknown>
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

const emit = defineEmits<{ (e: 'change', pagination: unknown): void }>()

function onChange(pagination: unknown) {
  emit('change', pagination)
}
</script>

<style scoped>
.list-alert {
  margin-bottom: 16px;
}

.list-filters {
  margin-bottom: 16px;
}
</style>
