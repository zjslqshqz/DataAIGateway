<template>
  <a-config-provider :locale="antdLocale" :theme="themeConfig">
    <router-view />
  </a-config-provider>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { theme as antdTheme } from 'ant-design-vue'
import zhCN from 'ant-design-vue/es/locale/zh_CN'
import enUS from 'ant-design-vue/es/locale/en_US'
import { useAppStore } from '@/stores/app'

const appStore = useAppStore()

const antdLocale = computed(() => (appStore.locale === 'zh-CN' ? zhCN : enUS))

const themeConfig = computed(() => ({
  algorithm: appStore.themeMode === 'dark' ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
  token: { colorPrimary: appStore.primaryColor },
}))
</script>
