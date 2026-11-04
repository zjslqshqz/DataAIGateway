<template>
  <div class="page-container">
    <div class="page-header">
      <div class="page-heading">
        <h2 class="page-title">{{ title }}</h2>
        <p v-if="$slots.subtitle" class="page-subtitle">
          <slot name="subtitle" />
        </p>
      </div>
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
/* 页面本身不再是白卡：内容区铺浅灰底，页面内的 a-card 负责承载内容（避免卡中卡）。 */
.page-container {
  background: transparent;
  padding: 0;
}

.page-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px 16px;
  margin-bottom: 16px;
}

.page-title {
  margin: 0;
  font-size: 20px;
  font-weight: 600;
  line-height: 1.4;
  letter-spacing: -0.01em;
}

.page-subtitle {
  margin: 4px 0 0;
  color: var(--app-text-tertiary);
  font-size: 13px;
}

.page-extra {
  display: flex;
  align-items: center;
  gap: 8px;
}
</style>
