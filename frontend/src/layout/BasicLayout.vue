<template>
  <a-layout class="basic-layout">
    <a-layout-sider
      v-model:collapsed="appStore.sidebarCollapsed"
      class="app-sider"
      :trigger="null"
      collapsible
      :width="224"
      :collapsed-width="64"
      breakpoint="lg"
    >
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">D</span>
        <span v-if="!appStore.sidebarCollapsed" class="brand-name">
          {{ $t('common.appName') }}
        </span>
      </div>
      <SideMenu />
    </a-layout-sider>
    <a-layout>
      <HeaderBar />
      <a-layout-content class="content">
        <SupportBanner />
        <ErrorBoundary>
          <router-view />
        </ErrorBoundary>
      </a-layout-content>
    </a-layout>
  </a-layout>
</template>

<script setup lang="ts">
import { useAppStore } from '@/stores/app'
import ErrorBoundary from '@/components/ErrorBoundary.vue'
import HeaderBar from '@/layout/HeaderBar.vue'
import SideMenu from '@/layout/SideMenu.vue'
import SupportBanner from '@/layout/SupportBanner.vue'

const appStore = useAppStore()
</script>

<style scoped>
.basic-layout {
  min-height: 100vh;
  background: var(--app-bg-layout);
}

.app-sider {
  box-shadow: 1px 0 0 var(--app-border);
}

.brand {
  height: var(--app-header-height);
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 18px;
  color: var(--app-on-dark);
  overflow: hidden;
  white-space: nowrap;
}

.brand-mark {
  flex: 0 0 auto;
  width: 28px;
  height: 28px;
  display: grid;
  place-items: center;
  border-radius: 8px;
  font-size: 15px;
  font-weight: 700;
  background: linear-gradient(135deg, var(--app-brand-solid-from), var(--app-brand-solid-to));
  color: var(--app-on-dark);
}

.brand-name {
  font-weight: 600;
  letter-spacing: 0.2px;
}

.content {
  padding: var(--app-content-padding);
}
</style>
