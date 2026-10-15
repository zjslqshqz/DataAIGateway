<template>
  <AppListPage :title="$t('users.title')" :data-source="rows" :loading="loading" row-key="id" size="small">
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

    <a-table-column key="username" :title="$t('users.username')" data-index="username" />
    <a-table-column key="role" :title="$t('users.role')" :width="160">
      <template #default="{ record }">
        <a-select
          :value="record.role"
          style="width: 100%"
          :disabled="isLastAdmin(record)"
          @change="(value: unknown) => onRoleChange(record, value as Role)"
        >
          <a-select-option v-for="r in ROLES" :key="r" :value="r">{{ r }}</a-select-option>
        </a-select>
      </template>
    </a-table-column>
    <a-table-column key="created_at" :title="$t('users.createdAt')" data-index="created_at" />
    <a-table-column key="actions" :title="$t('common.actions')" :width="100">
      <template #default="{ record }">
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
          <a-select-option v-for="r in ROLES" :key="r" :value="r">{{ r }}</a-select-option>
        </a-select>
      </a-form-item>
    </a-form>
  </a-modal>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import type { FormInstance } from 'ant-design-vue'
import type { Rule } from 'ant-design-vue/es/form'
import AppListPage from '@/components/AppListPage.vue'
import * as usersApi from '@/api/users'
import { ROLES, type Role, type User } from '@/types/user'
import { useUserStore } from '@/stores/user'

const { t } = useI18n()
const userStore = useUserStore()

const rows = ref<User[]>([])
const loading = ref(false)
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

const adminCount = computed(() => rows.value.filter((u) => u.role === 'admin').length)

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

async function load() {
  loading.value = true
  try {
    const page = await usersApi.list({ page: 1, page_size: 100 })
    rows.value = page.items
  } finally {
    loading.value = false
  }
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
  } catch {
    // 400/409（用户名重复等）已由响应拦截器提示；保留弹窗让用户修改
  } finally {
    saving.value = false
  }
}

async function onRoleChange(record: User, role: Role) {
  if (role === record.role) return
  if (record.role === 'admin' && role !== 'admin' && adminCount.value <= 1) {
    message.warning(t('users.lastAdmin'))
    return
  }
  try {
    const updated = await usersApi.updateRole(record.id, role)
    record.role = updated.role
    message.success(t('users.roleUpdated'))
  } catch {
    // 失败（如后端 409）时按服务端真值回滚显示
    await load()
  }
}

async function onDelete(record: User) {
  await usersApi.remove(record.id)
  message.success(t('users.deleted'))
  await load()
}

onMounted(load)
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
</style>
