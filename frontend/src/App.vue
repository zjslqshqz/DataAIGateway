<template>
  <a-config-provider :locale="antdLocale" :theme="themeConfig">
    <router-view />
  </a-config-provider>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import zhCN from 'ant-design-vue/es/locale/zh_CN'
import enUS from 'ant-design-vue/es/locale/en_US'
import { useAppStore } from '@/stores/app'
import { buildTheme } from '@/theme/antd'

const appStore = useAppStore()

const antdLocale = computed(() => (appStore.locale === 'zh-CN' ? zhCN : enUS))

const themeConfig = computed(() => buildTheme(appStore.themeMode, appStore.primaryColor))
</script>
