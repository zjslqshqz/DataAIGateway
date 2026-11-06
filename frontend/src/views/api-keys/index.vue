<template>
  <AppListPage
    :title="$t('apiKeys.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="id"
    size="small"
    :pagination="false"
    @retry="load"
  >
    <template #extra>
      <a-button type="primary" data-testid="api-key-create" @click="openCreate">
        <template #icon><PlusOutlined /></template>
        {{ $t('apiKeys.create') }}
      </a-button>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon :message="$t('apiKeys.hint')">
        <template #description>{{ $t('apiKeys.rules') }}</template>
      </a-alert>
    </template>

    <a-table-column key="name" :title="$t('apiKeys.name')" data-index="name" />
    <a-table-column key="role" :title="$t('apiKeys.role')" data-index="role" :width="140">
      <template #default="{ record }">{{ roleLabel(record.role) }}</template>
    </a-table-column>
    <a-table-column key="datasource_ids" :title="$t('apiKeys.datasources')" :width="220">
      <template #default="{ record }">{{ scopeLabel(record) }}</template>
    </a-table-column>
    <a-table-column key="status" :title="$t('apiKeys.status')" :width="120">
      <template #default="{ record }">
        <a-tag :color="record.enabled ? 'green' : 'default'">
          {{ record.enabled ? $t('apiKeys.enabled') : $t('apiKeys.revoked') }}
        </a-tag>
      </template>
    </a-table-column>
    <a-table-column key="expires_at" :title="$t('apiKeys.expiresAt')" :width="190">
      <template #default="{ record }">
        {{ record.expires_at ? formatDateTime(record.expires_at) : $t('apiKeys.neverExpires') }}
      </template>
    </a-table-column>
    <a-table-column key="created_at" :title="$t('apiKeys.createdAt')" :width="200">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
    <a-table-column key="last_used_at" :title="$t('apiKeys.lastUsedAt')" :width="200">
      <template #default="{ record }">{{ record.last_used_at || $t('apiKeys.never') }}</template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="240">
      <template #default="{ record }">
        <template v-if="record.enabled">
          <a data-testid="api-key-edit" @click="openEdit(record)">{{ $t('common.edit') }}</a>
          <a-divider type="vertical" />
          <a-popconfirm
            :title="$t('apiKeys.rotateConfirm', { name: record.name })"
            @confirm="onRotate(record)"
          >
            <a data-testid="api-key-rotate">{{ $t('apiKeys.rotate') }}</a>
          </a-popconfirm>
          <a-divider type="vertical" />
          <a-popconfirm
            :title="$t('apiKeys.revokeConfirm', { name: record.name })"
            @confirm="onRevoke(record)"
          >
            <a class="danger" data-testid="api-key-revoke">{{ $t('apiKeys.revoke') }}</a>
          </a-popconfirm>
        </template>
        <span v-else class="is-disabled">{{ $t('apiKeys.revoke') }}</span>
      </template>
    </a-table-column>

    <template #empty>{{ $t('apiKeys.empty') }}</template>
  </AppListPage>

  <a-modal
    v-model:open="modalOpen"
    :title="editing ? $t('apiKeys.editTitle') : $t('apiKeys.create')"
    :confirm-loading="saving"
    :ok-text="$t('common.save')"
    :cancel-text="$t('common.cancel')"
    @ok="onSubmit"
  >
    <a-form ref="formRef" layout="vertical" :model="form" :rules="rules">
      <a-form-item name="name" :label="$t('apiKeys.name')">
        <a-input v-model:value="form.name" :maxlength="64" data-testid="api-key-name" />
      </a-form-item>
      <a-form-item name="role" :label="$t('apiKeys.role')">
        <a-select v-model:value="form.role" data-testid="api-key-role">
          <a-select-option v-for="r in issuableRoles" :key="r" :value="r">
            {{ roleLabel(r) }}
          </a-select-option>
        </a-select>
      </a-form-item>
      <a-form-item :label="$t('apiKeys.expiresAt')" :extra="$t('apiKeys.expiresAtHint')">
        <a-date-picker
          v-model:value="expiresAt"
          show-time
          style="width: 100%"
          data-testid="api-key-expires-at"
          :placeholder="$t('apiKeys.neverExpires')"
        />
      </a-form-item>
      <a-form-item name="datasource_ids" :label="$t('apiKeys.datasources')">
        <a-select
          v-model:value="form.datasource_ids"
          mode="multiple"
          allow-clear
          :placeholder="$t('apiKeys.datasourcesPlaceholder')"
          :options="datasourceOptions"
          data-testid="api-key-datasources"
        />
      </a-form-item>
    </a-form>
  </a-modal>

  <a-modal v-model:open="secretOpen" :title="$t('apiKeys.secretTitle')" :footer="null" :closable="true">
    <a-alert type="warning" show-icon :message="$t('apiKeys.secretWarning')" />
    <a-typography-paragraph class="secret" copyable data-testid="api-key-secret">
      {{ createdSecret }}
    </a-typography-paragraph>
  </a-modal>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { computed, onMounted, reactive, ref } from 'vue'
import dayjs, { type Dayjs } from 'dayjs'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import type { FormInstance } from 'ant-design-vue'
import type { Rule } from 'ant-design-vue/es/form'
import AppListPage from '@/components/AppListPage.vue'
import * as apiKeysApi from '@/api/apiKeys'
import * as datasourceApi from '@/api/datasource'
import { ROLES, type Role } from '@/types/user'
import { useUserStore } from '@/stores/user'
import type { ApiKey } from '@/types/apiKey'

const { t } = useI18n()
const userStore = useUserStore()

const rows = ref<ApiKey[]>([])
const loading = ref(false)
const error = ref('')
const saving = ref(false)
const modalOpen = ref(false)
const secretOpen = ref(false)
const createdSecret = ref('')
const editing = ref<ApiKey | null>(null)
const expiresAt = ref<Dayjs | undefined>(undefined)
const formRef = ref<FormInstance>()
const form = reactive<{ name: string; role: Role; datasource_ids: string[] }>({
  name: '',
  role: 'viewer',
  datasource_ids: [],
})
const datasourceOptions = ref<{ label: string; value: string }[]>([])

const rules: Record<string, Rule[]> = {
  name: [{ required: true, message: t('apiKeys.nameRequired') }],
  role: [{ required: true, message: t('apiKeys.roleRequired') }],
}

/** 只能签发不高于自己的角色（后端同样校验，这里只是少走一趟 403）。 */
const ROLE_RANK: Record<Role, number> = { viewer: 0, operator: 1, admin: 2 }
const issuableRoles = computed<Role[]>(() => {
  const mine = userStore.userInfo?.role ?? 'viewer'
  return ROLES.filter((r) => ROLE_RANK[r] <= ROLE_RANK[mine])
})

function roleLabel(value: Role): string {
  return t(`users.role_${value}`)
}

function scopeLabel(record: ApiKey): string {
  if (record.datasource_ids.length === 0) return t('apiKeys.allDatasources')
  return record.datasource_ids.join(', ')
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    rows.value = await apiKeysApi.list()
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

async function loadDatasources() {
  try {
    const page = await datasourceApi.list({ page: 1, page_size: 100 })
    datasourceOptions.value = page.items.map((ds) => ({ label: `${ds.name} (${ds.id})`, value: ds.id }))
  } catch {
    // 拉不到数据源时仍可建「全租户」key（多选框为空）
  }
}

function openCreate() {
  editing.value = null
  form.name = ''
  form.role = 'viewer'
  form.datasource_ids = []
  expiresAt.value = undefined
  modalOpen.value = true
}

function openEdit(record: ApiKey) {
  editing.value = record
  form.name = record.name
  form.role = record.role
  form.datasource_ids = [...record.datasource_ids]
  expiresAt.value = record.expires_at ? dayjs(record.expires_at) : undefined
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
    const payload = {
      name: form.name.trim(),
      role: form.role,
      datasource_ids: form.datasource_ids,
      expires_at: expiresAt.value ? expiresAt.value.toISOString() : null,
    }
    if (editing.value) {
      await apiKeysApi.update(editing.value.id, payload)
      message.success(t('apiKeys.edited'))
    } else {
      const created = await apiKeysApi.create(payload)
      createdSecret.value = created.raw_key
      secretOpen.value = true
      message.success(t('apiKeys.created'))
    }
    modalOpen.value = false
    await load()
  } catch {
    // 400 / 403 已由响应拦截器提示，保留弹窗让用户修改
  } finally {
    saving.value = false
  }
}

async function onRotate(record: ApiKey) {
  const rotated = await apiKeysApi.rotate(record.id)
  createdSecret.value = rotated.raw_key
  secretOpen.value = true
  message.success(t('apiKeys.rotated'))
  await load()
}

async function onRevoke(record: ApiKey) {
  await apiKeysApi.revoke(record.id)
  message.success(t('apiKeys.revokedOk'))
  await load()
}

onMounted(() => {
  void load()
  void loadDatasources()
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

.secret {
  margin-top: 12px;
  padding: 12px;
  border-radius: 6px;
  background: var(--app-fill-quaternary, #f5f5f5);
  font-family: monospace;
  word-break: break-all;
}
</style>
