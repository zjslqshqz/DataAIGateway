<template>
  <a-spin :spinning="loading">
    <a-alert v-if="error" type="error" show-icon :message="error" />
    <a-empty v-else-if="empty" :description="emptyText || $t('common.empty')" />
    <slot v-else />
  </a-spin>
</template>

<script setup lang="ts">
/**
 * 加载 / 错误 / 空态占位（`docs/interfaces.md` §16.3）。
 *
 * 三种态互斥：`error` 优先于 `empty`；都为空时渲染默认插槽。页面在拉数据时
 * 传入 `loading`，出错时传 `error`，无数据时传 `empty`。
 */
withDefaults(
  defineProps<{
    loading?: boolean
    error?: string
    empty?: boolean
    emptyText?: string
  }>(),
  { loading: false, error: '', empty: false, emptyText: '' },
)
</script>
