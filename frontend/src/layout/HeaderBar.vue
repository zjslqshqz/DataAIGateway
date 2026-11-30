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
          <span class="avatar" aria-hidden="true">{{ userInitial }}</span>
          <span class="user-name">{{ userStore.userInfo?.username || '-' }}</span>
        </span>
        <template #overlay>
          <a-menu @click="onUserMenu">
            <a-menu-item key="security" data-testid="user-security">
              {{ $t('common.securitySettings') }}
            </a-menu-item>
            <a-menu-item key="logout">{{ $t('common.logout') }}</a-menu-item>
          </a-menu>
        </template>
      </a-dropdown>
    </div>
    <TotpSettingsModal v-model:open="securityOpen" />
  </a-layout-header>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { MenuFoldOutlined, MenuUnfoldOutlined, BulbFilled, BulbOutlined } from '@ant-design/icons-vue'
import { useAppStore, type Locale } from '@/stores/app'
import { useUserStore } from '@/stores/user'
import TotpSettingsModal from './TotpSettingsModal.vue'

const appStore = useAppStore()
const userStore = useUserStore()
const route = useRoute()
const router = useRouter()
const { t } = useI18n()

const securityOpen = ref(false)

const breadcrumbs = computed(() =>
  route.matched.filter((r) => r.meta.title).map((r) => t(r.meta.title as string)),
)

const userInitial = computed(() => (userStore.userInfo?.username || '?').slice(0, 1).toUpperCase())

function onLocaleChange(value: unknown) {
  appStore.setLocale(value as Locale)
}

function onUserMenu({ key }: { key: string | number }) {
  if (key === 'security') {
    securityOpen.value = true
    return
  }
  if (key === 'logout') {
    userStore.logout()
    router.push('/login')
  }
}
</script>

<style scoped>
.header {
  position: sticky;
  top: 0;
  z-index: 20;
  height: var(--app-header-height);
  line-height: normal;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 var(--app-content-padding);
  background: var(--app-header-bg);
  backdrop-filter: saturate(180%) blur(12px);
  border-bottom: 1px solid var(--app-border);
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
  gap: 8px;
  padding: 4px 8px;
  border-radius: 8px;
  transition: background var(--app-transition);
}

.user:hover {
  background: var(--app-fill);
}

.avatar {
  width: 24px;
  height: 24px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--app-hover-bg);
  color: var(--app-focus-ring);
  font-size: 12px;
  font-weight: 600;
}

.user-name {
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 窄屏：收敛头部间距，隐藏用户名只留头像，避免顶栏横向溢出。 */
@media (width <= 767px) {
  .header {
    padding: 0 8px;
  }

  .left,
  .right {
    gap: 4px;
    min-width: 0;
  }

  .user {
    padding: 4px;
  }

  .user-name {
    display: none;
  }
}
</style>
