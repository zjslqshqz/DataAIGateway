import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import i18n from '@/locales'
import { DEFAULT_PRIMARY_COLOR } from '@/theme/tokens'

export type ThemeMode = 'light' | 'dark'
export type Locale = 'zh-CN' | 'en-US'

const THEME_KEY = 'app.themeMode'
const LOCALE_KEY = 'app.locale'
const SIDEBAR_KEY = 'app.sidebarCollapsed'
const PRIMARY_KEY = 'app.primaryColor'

/** 应用级状态：主题 / 语言 / 侧边栏。FE-03 继续在此扩展。 */
export const useAppStore = defineStore('app', () => {
  const themeMode = ref<ThemeMode>((localStorage.getItem(THEME_KEY) as ThemeMode) || 'light')
  const savedLocale = localStorage.getItem(LOCALE_KEY)
  const locale = ref<Locale>(savedLocale === 'en-US' ? 'en-US' : 'zh-CN')
  const sidebarCollapsed = ref<boolean>(localStorage.getItem(SIDEBAR_KEY) === 'true')
  const primaryColor = ref<string>(localStorage.getItem(PRIMARY_KEY) || DEFAULT_PRIMARY_COLOR)

  function applyTheme() {
    document.documentElement.dataset.theme = themeMode.value
    document.documentElement.classList.toggle('dark', themeMode.value === 'dark')
  }

  watch(
    themeMode,
    (v) => {
      localStorage.setItem(THEME_KEY, v)
      applyTheme()
    },
    { immediate: true },
  )
  // 语言是持久化状态 + i18n 运行时的单一来源：刷新后从 localStorage 恢复，切换时即时生效。
  watch(
    locale,
    (v) => {
      localStorage.setItem(LOCALE_KEY, v)
      i18n.global.locale.value = v
    },
    { immediate: true },
  )
  watch(sidebarCollapsed, (v) => localStorage.setItem(SIDEBAR_KEY, String(v)))
  watch(primaryColor, (v) => localStorage.setItem(PRIMARY_KEY, v))

  function toggleTheme() {
    themeMode.value = themeMode.value === 'light' ? 'dark' : 'light'
  }
  function toggleSidebar() {
    sidebarCollapsed.value = !sidebarCollapsed.value
  }
  function setLocale(v: Locale) {
    locale.value = v
  }
  function setPrimaryColor(v: string) {
    primaryColor.value = v
  }

  return {
    themeMode,
    locale,
    sidebarCollapsed,
    primaryColor,
    toggleTheme,
    toggleSidebar,
    setLocale,
    setPrimaryColor,
  }
})
