<template>
  <a-skeleton v-if="skeleton && loading" active :paragraph="{ rows: 6 }" />
  <a-spin v-else :spinning="loading">
    <a-result
      v-if="error"
      class="async-error"
      status="error"
      :title="$t('error.loadFailed')"
      :sub-title="error"
    >
      <template v-if="retry" #extra>
        <a-button type="primary" @click="retry">{{ $t('common.retry') }}</a-button>
      </template>
    </a-result>
    <a-empty v-else-if="empty" :description="emptyText || $t('common.empty')" />
    <slot v-else />
  </a-spin>
</template>

<script setup lang="ts">
/**
 * 加载 / 错误 / 空态占位（docs/interfaces.md §16.3）。
 *
 * 三种态互斥：error 优先于 empty；都为空时渲染默认插槽。页面在拉数据时
 * 传入 loading，出错时传 error，无数据时传 empty。
 * skeleton 打开后，加载态改为骨架屏（适合表格/图表面板）；默认仍是转圈。
 * 传入 retry 回调后错误态显示重试按钮（FE2）。
 */
withDefaults(
  defineProps<{
    loading?: boolean
    error?: string
    empty?: boolean
    emptyText?: string
    skeleton?: boolean
    /** 错误态「重试」回调；传入才显示重试按钮。 */
    retry?: () => void
  }>(),
  { loading: false, error: '', empty: false, emptyText: '', skeleton: false, retry: undefined },
)
</script>

<style scoped>
.async-error {
  padding: 16px 0;
}
</style>
