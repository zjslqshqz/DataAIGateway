<template>
  <a-layout class="basic-layout">
    <a-layout-sider v-model:collapsed="appStore.sidebarCollapsed" :trigger="null" collapsible>
      <div class="logo">{{ $t('common.appName') }}</div>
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
}

.logo {
  height: 48px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--app-on-dark);
  font-weight: 600;
  overflow: hidden;
  white-space: nowrap;
}

.content {
  margin: 16px;
}
</style>
