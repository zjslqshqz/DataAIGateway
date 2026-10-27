<template>
  <a-layout-header class="header">
    <div class="left">
      <a-button type="text" :aria-label="$t('common.toggleSidebar')" @click="appStore.toggleSidebar()">
        <template #icon>
          <MenuUnfoldOutlined v-if="appStore.sidebarCollapsed" />
          <MenuFoldOutlined v-else />
        </template>
      </a-button>
      <a-breadcrumb>
        <a-breadcrumb-item v-for="item in breadcrumbs" :key="item">{{ item }}</a-breadcrumb-item>
      </a-breadcrumb>
    </div>
    <div class="right">
      <a-tooltip :title="$t('common.toggleTheme')">
        <a-button type="text" :aria-label="$t('common.toggleTheme')" @click="appStore.toggleTheme()">
          <template #icon>
            <BulbOutlined v-if="appStore.themeMode === 'light'" />
            <BulbFilled v-else />
          </template>
        </a-button>
      </a-tooltip>
      <a-select
        :value="appStore.locale"
        size="small"
        style="width: 96px"
        :aria-label="$t('common.language')"
        @change="onLocaleChange"
      >
        <a-select-option value="zh-CN">{{ $t('common.languageZh') }}</a-select-option>
        <a-select-option value="en-US">{{ $t('common.languageEn') }}</a-select-option>
      </a-select>
      <a-dropdown>
        <span class="user">
          <UserOutlined />
          {{ userStore.userInfo?.username || '-' }}
        </span>
        <template #overlay>
          <a-menu @click="onUserMenu">
            <a-menu-item key="logout">{{ $t('common.logout') }}</a-menu-item>
          </a-menu>
        </template>
      </a-dropdown>
    </div>
  </a-layout-header>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import {
  MenuFoldOutlined,
  MenuUnfoldOutlined,
  BulbFilled,
  BulbOutlined,
  UserOutlined,
} from '@ant-design/icons-vue'
import { useAppStore, type Locale } from '@/stores/app'
import { useUserStore } from '@/stores/user'

const appStore = useAppStore()
const userStore = useUserStore()
const route = useRoute()
const router = useRouter()
const { t } = useI18n()

const breadcrumbs = computed(() =>
  route.matched.filter((r) => r.meta.title).map((r) => t(r.meta.title as string)),
)

function onLocaleChange(value: unknown) {
  appStore.setLocale(value as Locale)
}

function onUserMenu({ key }: { key: string | number }) {
  if (key === 'logout') {
    userStore.logout()
    router.push('/login')
  }
}
</script>

<style scoped>
.header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 16px;
}

.left,
.right {
  display: flex;
  align-items: center;
  gap: 12px;
}

.user {
  cursor: pointer;
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
</style>
