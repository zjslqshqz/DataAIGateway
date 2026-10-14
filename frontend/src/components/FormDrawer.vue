<template>
  <a-drawer :open="open" :title="title" :width="width" :mask-closable="maskClosable" @close="close">
    <slot />

    <template #footer>
      <slot name="footer">
        <a-space>
          <a-button @click="close">{{ cancelText || $t('common.cancel') }}</a-button>
          <a-button type="primary" :loading="loading" @click="emit('submit')">
            {{ okText || $t('common.save') }}
          </a-button>
        </a-space>
      </slot>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
/**
 * 表单抽屉（`docs/interfaces.md` §16.3）：统一 open/title/宽度与底部操作。
 *
 * 默认底部为「取消 / 保存」；需要更多按钮（如数据源抽屉的「测试连接」）用
 * `#footer` 覆盖。`submit` 由父组件处理（校验 + 提交）。
 */
withDefaults(
  defineProps<{
    open: boolean
    title?: string
    width?: number | string
    loading?: boolean
    okText?: string
    cancelText?: string
    maskClosable?: boolean
  }>(),
  { title: '', width: 560, loading: false, okText: '', cancelText: '', maskClosable: false },
)

const emit = defineEmits<{ (e: 'update:open', v: boolean): void; (e: 'submit'): void }>()

function close() {
  emit('update:open', false)
}
</script>
