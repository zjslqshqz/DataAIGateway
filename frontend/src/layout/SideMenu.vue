<template>
  <a-menu theme="dark" mode="inline" :selected-keys="selectedKeys" @click="onClick">
    <a-menu-item v-for="item in menus" :key="item.path">
      <template v-if="item.icon" #icon>
        <component :is="ICONS[item.icon]" />
      </template>
      <span>{{ t(item.title) }}</span>
    </a-menu-item>
  </a-menu>
</template>

<script setup lang="ts">
import { computed, type Component } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import {
  ApiOutlined,
  BarChartOutlined,
  BugOutlined,
  CloudServerOutlined,
  ClusterOutlined,
  CodeOutlined,
  DashboardOutlined,
  DatabaseOutlined,
  FileTextOutlined,
  FolderOpenOutlined,
  GlobalOutlined,
  HistoryOutlined,
  KeyOutlined,
  MessageOutlined,
  RobotOutlined,
  SafetyOutlined,
  SettingOutlined,
  TeamOutlined,
  UserOutlined,
} from '@ant-design/icons-vue'
import { routes } from '@/router/routes'
import { useUserStore } from '@/stores/user'
import type { Role } from '@/types/user'

const ICONS: Record<string, Component> = {
  DashboardOutlined,
  BarChartOutlined,
  DatabaseOutlined,
  CodeOutlined,
  RobotOutlined,
  ApiOutlined,
  FolderOpenOutlined,
  MessageOutlined,
  BugOutlined,
  SafetyOutlined,
  FileTextOutlined,
  SettingOutlined,
  TeamOutlined,
  UserOutlined,
  CloudServerOutlined,
  ClusterOutlined,
  GlobalOutlined,
  HistoryOutlined,
  KeyOutlined,
}

interface MenuItem {
  path: string
  title: string
  icon?: string
}

const route = useRoute()
const router = useRouter()
const { t } = useI18n()
const userStore = useUserStore()

const menus = computed<MenuItem[]>(() => {
  const layout = routes.find((r) => r.path === '/')
  const children = (layout?.children ?? []) as Array<{
    path: string
    meta?: { title?: string; icon?: string; hidden?: boolean; roles?: string[] }
  }>
  return children
    .filter((c) => !c.meta?.hidden)
    .filter((c) => !c.meta?.roles || c.meta.roles.some((r) => userStore.roles.includes(r as Role)))
    .map((c) => ({ path: `/${c.path}`, title: c.meta?.title ?? c.path, icon: c.meta?.icon }))
})

const selectedKeys = computed(() => [route.path])

function onClick({ key }: { key: string | number }) {
  router.push(String(key))
}
</script>
