import type { Router } from 'vue-router'
import { useUserStore } from '@/stores/user'
import { getToken } from '@/utils/auth'
import type { Role } from '@/types/user'

const WHITE_LIST = ['/login', '/403', '/404']

export function setupGuard(router: Router) {
  router.beforeEach(async (to) => {
    const token = getToken()
    if (WHITE_LIST.includes(to.path)) return true
    if (!token) {
      return { path: '/login', query: { redirect: to.fullPath } }
    }

    // token 存在但无用户信息（如首次刷新）→ 调 /auth/userinfo 拉取（interfaces.md §5.2）
    const userStore = useUserStore()
    if (!userStore.userInfo) {
      try {
        await userStore.fetchUserInfo()
      } catch {
        userStore.logout()
        return { path: '/login', query: { redirect: to.fullPath } }
      }
    }

    const roles = to.meta.roles
    if (roles && roles.length > 0 && !roles.some((r) => userStore.roles.includes(r as Role))) {
      return { path: '/403' }
    }
    return true
  })
}
