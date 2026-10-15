<template>
  <div class="page-container">
    <div class="page-header">
      <h2 class="page-title">{{ title }}</h2>
      <div class="page-extra">
        <slot name="extra" />
      </div>
    </div>
    <div class="page-body">
      <slot />
    </div>
  </div>
</template>

<script setup lang="ts">
defineProps<{ title?: string }>()
</script>

<style scoped>
.page-container {
  background: var(--app-bg-container);
  border-radius: 8px;
  padding: 16px;
}

.page-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 16px;
}

.page-title {
  margin: 0;
  font-size: 18px;
}
</style>
