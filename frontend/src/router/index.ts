import { createRouter, createWebHistory } from 'vue-router'
import { routes } from './routes'
import { setupGuard } from './guard'
import i18n from '@/locales'

const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes,
})

setupGuard(router)

router.afterEach((to) => {
  const key = to.meta.title
  if (key) {
    document.title = `${i18n.global.t(key)} · ${i18n.global.t('common.appName')}`
  }
})

export default router
