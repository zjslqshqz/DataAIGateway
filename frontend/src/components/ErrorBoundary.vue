<template>
  <a-result v-if="error" status="error" :title="$t('error.boundaryTitle')" :sub-title="error.message">
    <template #extra>
      <a-button type="primary" @click="retry">{{ $t('error.boundaryRetry') }}</a-button>
    </template>
  </a-result>
  <slot v-else />
</template>

<script setup lang="ts">
import { onErrorCaptured, ref } from 'vue'

/**
 * 渲染错误边界（`optimization-plan` §3.3「错误边界」）。
 *
 * 捕获子树在渲染 / 生命周期中抛出的错误，改渲染错误态而非整页白屏；
 * 返回 `false` 阻止错误继续向 App 冒泡。「重试」清空错误让子树重新渲染。
 */
const error = ref<Error | null>(null)

onErrorCaptured((err) => {
  error.value = err instanceof Error ? err : new Error(String(err))
  // 已在此处理，阻止继续向上冒泡（否则会打到全局 handler / 控制台）
  return false
})

function retry() {
  error.value = null
}
</script>
