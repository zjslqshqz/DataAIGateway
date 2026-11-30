<template>
  <AppListPage
    :title="$t('users.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="id"
    size="small"
    :pagination="pagination"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-button type="primary" data-testid="user-create" @click="openCreate">
        <template #icon><PlusOutlined /></template>
        {{ $t('users.create') }}
      </a-button>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon :message="$t('users.hint')">
        <template #description>{{ $t('users.rules') }}</template>
      </a-alert>
    </template>

    <a-table-column key="username" :title="$t('users.username')" data-index="username" :sorter="true" />
    <a-table-column key="role" :title="$t('users.role')" data-index="role" :width="160" :sorter="true">
      <template #default="{ record }">
        <a-select
          :value="record.role"
          style="width: 100%"
          :disabled="isLastAdmin(record)"
          @change="(value: unknown) => onRoleChange(record, value as Role)"
        >
          <a-select-option v-for="r in ROLES" :key="r" :value="r">{{ roleLabel(r) }}</a-select-option>
        </a-select>
      </template>
    </a-table-column>
    <a-table-column key="created_at" :title="$t('users.createdAt')" :sorter="true">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
    <a-table-column key="totp" :title="$t('users.totp')" :width="130">
      <template #default="{ record }">
        <a-badge
          :status="record.totp_enabled ? 'success' : 'default'"
          :text="record.totp_enabled ? $t('users.totpOn') : $t('users.totpOff')"
        />
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="340">
      <template #default="{ record }">
        <a data-testid="user-permissions" @click="openPermissions(record)">
          {{ $t('users.permissions') }}
        </a>
        <a-divider type="vertical" />
        <a-popconfirm
          :title="$t('users.revokeConfirm', { name: record.username })"
          @confirm="onRevoke(record)"
        >
          <a data-testid="user-revoke" :class="{ danger: true }">{{ $t('users.revoke') }}</a>
        </a-popconfirm>
        <template v-if="record.totp_enabled">
          <a-divider type="vertical" />
          <a-popconfirm
            :title="$t('users.resetTotpConfirm', { name: record.username })"
            @confirm="onResetTotp(record)"
          >
            <a data-testid="user-reset-totp" class="danger">{{ $t('users.resetTotp') }}</a>
          </a-popconfirm>
        </template>
        <a-divider type="vertical" />
        <a-tooltip :title="deleteBlockReason(record)">
          <a-popconfirm
            :title="$t('users.deleteConfirm', { name: record.username })"
            :disabled="!canDelete(record)"
            @confirm="onDelete(record)"
          >
            <a :class="{ danger: canDelete(record), 'is-disabled': !canDelete(record) }">
              {{ $t('common.delete') }}
            </a>
          </a-popconfirm>
        </a-tooltip>
      </template>
    </a-table-column>

    <template #empty>{{ $t('users.empty') }}</template>
  </AppListPage>

  <a-modal
    v-model:open="modalOpen"
    :title="$t('users.create')"
    :confirm-loading="saving"
    :ok-text="$t('common.save')"
    :cancel-text="$t('common.cancel')"
    @ok="onSubmit"
  >
    <a-form ref="formRef" layout="vertical" :model="form" :rules="rules">
      <a-form-item name="username" :label="$t('users.username')">
        <a-input v-model:value="form.username" data-testid="user-username" />
      </a-form-item>
      <a-form-item name="password" :label="$t('users.password')">
        <a-input-password
          v-model:value="form.password"
          autocomplete="new-password"
          data-testid="user-password"
        />
      </a-form-item>
      <a-form-item name="role" :label="$t('users.role')">
        <a-select v-model:value="form.role" data-testid="user-role">
          <a-select-option v-for="r in ROLES" :key="r" :value="r">{{ roleLabel(r) }}</a-select-option>
        </a-select>
      </a-form-item>
    </a-form>
  </a-modal>

  <a-drawer
    v-model:open="permOpen"
    :title="$t('users.perms.title', { name: permTarget?.username ?? '' })"
    width="460"
  >
    <a-spin :spinning="permLoading">
      <a-descriptions :column="1" size="small" bordered>
        <a-descriptions-item :label="$t('users.perms.role')">
          {{ permData ? roleLabel(permData.role as Role) : '-' }}
        </a-descriptions-item>
        <a-descriptions-item :label="$t('users.perms.tenant')">
          {{ permData?.tenant_id ?? '-' }}
        </a-descriptions-item>
      </a-descriptions>

      <div class="section">
        <div class="section-title">{{ $t('users.perms.operations') }}</div>
        <a-space v-if="permData?.operations.length" wrap data-testid="perm-operations">
          <a-tag v-for="op in permData.operations" :key="op">{{ op }}</a-tag>
        </a-space>
        <a-empty v-else :description="$t('users.perms.empty')" />
      </div>

      <div class="section">
        <div class="section-title">{{ $t('users.perms.tools') }}</div>
        <a-space v-if="permData?.tools.length" wrap data-testid="perm-tools">
          <a-tag v-for="tool in permData.tools" :key="tool">{{ tool }}</a-tag>
        </a-space>
        <a-empty v-else :description="$t('users.perms.noTools')" />
      </div>

      <a-alert class="hint" type="info" show-icon :message="$t('users.perms.hint')" />
    </a-spin>
  </a-drawer>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { onMounted, reactive, ref } from 'vue'
import { message, Modal } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import type { FormInstance } from 'ant-design-vue'
import type { Rule } from 'ant-design-vue/es/form'
import AppListPage from '@/components/AppListPage.vue'
import { useTableQuery } from '@/composables/useTableQuery'
import * as permissionsApi from '@/api/permissions'
import type { PermissionPreview } from '@/api/permissions'
import * as usersApi from '@/api/users'
import { ROLES, type Role, type User } from '@/types/user'
import { useUserStore } from '@/stores/user'

const { t } = useI18n()
const userStore = useUserStore()

// 服务端分页 + 排序（契约 §2 / §2.1：page/page_size/sort_by/order）
const { rows, page, loading, error, pagination, load, onTableChange } = useTableQuery<User>({
  fetch: ({ page, page_size, sort_by, order }) => usersApi.list({ page, page_size, sort_by, order }),
})
const saving = ref(false)
const modalOpen = ref(false)
const formRef = ref<FormInstance>()
const form = reactive<{ username: string; password: string; role: Role }>({
  username: '',
  password: '',
  role: 'viewer',
})

const rules: Record<string, Rule[]> = {
  username: [{ required: true, message: t('users.usernameRequired') }],
  password: [{ required: true, message: t('users.passwordRequired') }],
  role: [{ required: true, message: t('users.roleRequired') }],
}

/**
 * 租户内 admin 总数（独立于当前页）：列表分页后「最后一个 admin」判断不能只看
 * 当前页。一次性拉全量（`page_size` 上限 100）计数；超 100 用户时少计只会让守卫
 * 更保守（后端 409 仍是最终防线）。
 */
const adminCount = ref(0)
async function loadAdminCount() {
  try {
    const all = await usersApi.list({ page: 1, page_size: 100 })
    adminCount.value = all.items.filter((u) => u.role === 'admin').length
  } catch {
    // 计数失败不阻塞列表；后端「最后一个 admin」防护仍生效
  }
}

/** 角色词表 → 展示文案；`role` 本身是 wire 值，只在确认弹窗/下拉里翻译。 */
function roleLabel(role: Role): string {
  return t(`users.role_${role}`)
}

function isSelf(record: User): boolean {
  return !!userStore.userInfo && record.username === userStore.userInfo.username
}
/** 租户内最后一个 admin：禁止降级 / 删除（契约 §5.3）。 */
function isLastAdmin(record: User): boolean {
  return record.role === 'admin' && adminCount.value <= 1
}
function canDelete(record: User): boolean {
  return !isSelf(record) && !isLastAdmin(record)
}
function deleteBlockReason(record: User): string {
  if (isSelf(record)) return t('users.selfDelete')
  if (isLastAdmin(record)) return t('users.lastAdmin')
  return ''
}

function openCreate() {
  form.username = ''
  form.password = ''
  form.role = 'viewer'
  modalOpen.value = true
}

async function onSubmit() {
  try {
    await formRef.value?.validate()
  } catch {
    return
  }
  saving.value = true
  try {
    await usersApi.create({ ...form })
    message.success(t('users.created'))
    modalOpen.value = false
    await load()
    if (form.role === 'admin') await loadAdminCount()
  } catch {
    // 400/409（用户名重复等）已由响应拦截器提示；保留弹窗让用户修改
  } finally {
    saving.value = false
  }
}

/**
 * 角色变更即提权：先二次确认再落库（FE3）。
 * 下拉是受控的（:value 绑 record.role），确认前不改数据 ⇒ 取消时自动还原为
 * 服务端值；确认后按响应真值更新，失败则重拉回滚。
 */
function onRoleChange(record: User, role: Role) {
  if (role === record.role) return
  if (record.role === 'admin' && role !== 'admin' && adminCount.value <= 1) {
    message.warning(t('users.lastAdmin'))
    return
  }
  Modal.confirm({
    title: t('users.roleChangeConfirm', {
      name: record.username,
      from: roleLabel(record.role),
      to: roleLabel(role),
    }),
    okText: t('common.confirm'),
    cancelText: t('common.cancel'),
    onOk: async () => {
      try {
        const updated = await usersApi.updateRole(record.id, role)
        record.role = updated.role
        message.success(t('users.roleUpdated'))
        await loadAdminCount()
      } catch {
        // 失败（如后端 409）时按服务端真值回滚显示
        await load()
      }
    },
  })
}

/** 权限试算抽屉（§27）：只读，不签发令牌、不写任何状态。 */
const permOpen = ref(false)
const permLoading = ref(false)
const permTarget = ref<User | null>(null)
const permData = ref<PermissionPreview | null>(null)

async function openPermissions(record: User) {
  permTarget.value = record
  permData.value = null
  permOpen.value = true
  permLoading.value = true
  try {
    permData.value = await permissionsApi.preview(record.id)
  } catch {
    // 404（用户刚被删）/ 403 已由响应拦截器提示；抽屉保持空态
  } finally {
    permLoading.value = false
  }
}

/** 吊销该用户全部令牌（§23.3）：幂等，成功后他需要重新登录。 */
async function onRevoke(record: User) {
  await usersApi.revokeTokens(record.id)
  message.success(t('users.revoked', { name: record.username }))
}

/** §5.3 / §51：管理员重置丢失设备的用户（同时吊销其现有会话）。 */
async function onResetTotp(record: User) {
  await usersApi.resetTotp(record.id)
  message.success(t('users.resetTotpDone', { name: record.username }))
  await load()
}

async function onDelete(record: User) {
  await usersApi.remove(record.id)
  message.success(t('users.deleted'))
  // 删空当前页且非首页时回退一页，避免停在空页
  if (page.value > 1 && rows.value.length === 1) page.value -= 1
  await load()
  await loadAdminCount()
}

onMounted(() => {
  void load()
  void loadAdminCount()
})
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}

.danger {
  color: var(--app-error);
}

.is-disabled {
  color: var(--app-text-tertiary);
  cursor: not-allowed;
}

.section {
  margin-top: 16px;
}

.section-title {
  margin-bottom: 8px;
  font-weight: 500;
}
</style>
