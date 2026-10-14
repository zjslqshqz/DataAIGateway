<template>
  <a-tag :color="color">
    <slot>{{ label }}</slot>
  </a-tag>
</template>

<script setup lang="ts">
/**
 * 状态标签（`docs/interfaces.md` §16.3）。
 *
 * 只负责渲染 `<a-tag>`；**颜色/文案的映射留在 `utils/*Status.ts` 这类单一来源文件**
 * （沿用 `utils/auditStatus.ts` 的模式），页面传入已解析的 `color` 与文案。
 */
defineProps<{ color?: string; label?: string }>()
</script>
