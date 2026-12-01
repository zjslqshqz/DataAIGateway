import type { RouteRecordRaw } from 'vue-router'
import BasicLayout from '@/layout/BasicLayout.vue'
import { getToken } from '@/utils/auth'

export const routes: RouteRecordRaw[] = [
  {
    path: '/login',
    name: 'login',
    component: () => import('@/views/login/index.vue'),
    meta: { title: 'login.title', hidden: true, requiresAuth: false },
  },
  {
    path: '/',
    component: BasicLayout,
    // 未登录时直接命中 /login，避免先到 /dashboard 再被守卫弹回（首屏两跳）。
    redirect: () => (getToken() ? '/dashboard' : '/login'),
    children: [
      {
        path: 'dashboard',
        name: 'dashboard',
        component: () => import('@/views/dashboard/index.vue'),
        meta: { title: 'menu.dashboard', icon: 'DashboardOutlined' },
      },
      {
        path: 'usage',
        name: 'usage',
        component: () => import('@/views/usage/index.vue'),
        meta: { title: 'menu.usage', icon: 'BarChartOutlined' },
      },
      {
        path: 'datasource',
        name: 'datasource',
        component: () => import('@/views/datasource/list.vue'),
        meta: { title: 'menu.datasource', icon: 'DatabaseOutlined', roles: ['admin', 'operator', 'viewer'] },
      },
      {
        path: 'datasource/:id',
        name: 'datasource-detail',
        component: () => import('@/views/datasource/detail.vue'),
        meta: { title: 'menu.datasource', hidden: true },
      },
      {
        path: 'sql-editor',
        name: 'sql-editor',
        component: () => import('@/views/sql-editor/index.vue'),
        meta: { title: 'menu.sqlEditor', icon: 'CodeOutlined' },
      },
      {
        path: 'ai',
        name: 'ai-assistant',
        component: () => import('@/views/ai/index.vue'),
        meta: { title: 'menu.aiAssistant', icon: 'RobotOutlined' },
      },
      {
        path: 'mcp-tools',
        name: 'mcp-tools',
        component: () => import('@/views/mcp-tools/index.vue'),
        meta: { title: 'menu.mcpTools', icon: 'ApiOutlined' },
      },
      {
        path: 'mcp-resources',
        name: 'mcp-resources',
        component: () => import('@/views/mcp-resources/index.vue'),
        meta: { title: 'menu.mcpResources', icon: 'FolderOpenOutlined' },
      },
      {
        path: 'mcp-prompts',
        name: 'mcp-prompts',
        component: () => import('@/views/mcp-prompts/index.vue'),
        meta: { title: 'menu.mcpPrompts', icon: 'MessageOutlined' },
      },
      {
        path: 'mcp-external',
        name: 'mcp-external',
        component: () => import('@/views/mcp-external/index.vue'),
        meta: { title: 'menu.mcpExternal', icon: 'GlobalOutlined', roles: ['admin'] },
      },
      {
        path: 'mcp-debug',
        name: 'mcp-debug',
        component: () => import('@/views/mcp-debug/index.vue'),
        meta: { title: 'menu.mcpDebug', icon: 'BugOutlined' },
      },
      {
        path: 'tool-policies',
        name: 'tool-policies',
        component: () => import('@/views/tool-policies/index.vue'),
        meta: { title: 'menu.toolPolicies', icon: 'SafetyOutlined', roles: ['admin'] },
      },
      {
        path: 'audit',
        name: 'audit',
        component: () => import('@/views/audit/index.vue'),
        meta: { title: 'menu.audit', icon: 'FileTextOutlined', roles: ['admin', 'operator'] },
      },
      {
        path: 'admin-changes',
        name: 'admin-changes',
        component: () => import('@/views/admin-changes/index.vue'),
        meta: { title: 'menu.adminChanges', icon: 'HistoryOutlined', roles: ['admin', 'operator'] },
      },
      {
        path: 'settings',
        name: 'settings',
        component: () => import('@/views/settings/index.vue'),
        meta: { title: 'menu.settings', icon: 'SettingOutlined', roles: ['admin'] },
      },
      {
        path: 'roles',
        name: 'roles',
        component: () => import('@/views/roles/index.vue'),
        meta: { title: 'menu.roles', icon: 'TeamOutlined', roles: ['admin'] },
      },
      {
        path: 'api-keys',
        name: 'api-keys',
        component: () => import('@/views/api-keys/index.vue'),
        meta: { title: 'menu.apiKeys', icon: 'KeyOutlined', roles: ['admin'] },
      },
      {
        path: 'users',
        name: 'users',
        component: () => import('@/views/users/index.vue'),
        meta: { title: 'menu.users', icon: 'UserOutlined', roles: ['admin'] },
      },
      {
        path: 'tenants',
        name: 'tenants',
        component: () => import('@/views/tenants/index.vue'),
        meta: { title: 'menu.tenants', icon: 'ClusterOutlined', roles: ['admin'] },
      },
      {
        // 跨租户只读汇总（§29）：角色先按 admin 过滤，租户限制由服务端 403 兜底，
        // 页面把 403 渲染成权限边界提示而不是错误态。
        path: 'platform',
        name: 'platform',
        component: () => import('@/views/platform/index.vue'),
        meta: { title: 'menu.platform', icon: 'CloudServerOutlined', roles: ['admin'] },
      },
    ],
  },
  {
    path: '/403',
    name: 'forbidden',
    component: () => import('@/views/error/403.vue'),
    meta: { title: 'error.403', hidden: true, requiresAuth: false },
  },
  {
    path: '/:pathMatch(.*)*',
    name: 'not-found',
    component: () => import('@/views/error/404.vue'),
    meta: { title: 'error.404', hidden: true, requiresAuth: false },
  },
]
