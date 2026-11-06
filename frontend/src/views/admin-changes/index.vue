<template>
  <AppListPage
    :title="$t('adminChanges.title')"
    :data-source="items"
    :loading="loading"
    :error="error"
    row-key="id"
    :pagination="pagination"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-select
        v-model:value="action"
        style="width: 220px"
        data-testid="change-action"
        :placeholder="$t('adminChanges.allActions')"
        allow-clear
        @change="onSearch"
      >
        <a-select-option v-for="item in ACTIONS" :key="item" :value="item">{{ item }}</a-select-option>
      </a-select>
    </template>

    <template #empty>
      <a-empty :description="$t('adminChanges.emptyHint')" />
    </template>

    <a-table-column key="created_at" :title="$t('adminChanges.time')">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
    <a-table-column key="actor" :title="$t('adminChanges.actor')">
      <template #default="{ record }">
        <span>{{ record.actor_user_id || '—' }}</span>
        <span class="actor-role">({{ record.actor_role }})</span>
      </template>
    </a-table-column>
    <a-table-column key="action" :title="$t('adminChanges.action')" data-index="action" />
    <a-table-column key="target" :title="$t('adminChanges.target')">
      <template #default="{ record }">{{ record.target || '—' }}</template>
    </a-table-column>
    <a-table-column key="state" :title="$t('adminChanges.state')">
      <template #default="{ record }">
        <a-tag v-if="isRead(record.action)" color="blue">{{ $t('adminChanges.readOnly') }}</a-tag>
        <a-tag v-else-if="record.rolled_back_at" color="default">{{ $t('adminChanges.rolledBack') }}</a-tag>
        <a-tag v-else-if="record.reversible" color="green">{{ $t('adminChanges.reversible') }}</a-tag>
        <a-tag v-else color="orange">{{ $t('adminChanges.irreversible') }}</a-tag>
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')">
      <template #default="{ record }">
        <a-button size="small" @click="openDetail(record)">{{ $t('adminChanges.detail') }}</a-button>
        <a-popconfirm
          v-if="record.reversible && !record.rolled_back_at"
          :title="$t('adminChanges.rollbackConfirm')"
          @confirm="onRollback(record)"
        >
          <a-button size="small" danger style="margin-left: 8px" data-testid="change-rollback">
            {{ $t('adminChanges.rollback') }}
          </a-button>
        </a-popconfirm>
      </template>
    </a-table-column>

    <template #expandedRowRender="{ record }">
      <pre class="params">{{ renderPair(record) }}</pre>
    </template>
  </AppListPage>

  <a-drawer :open="!!detail" :title="$t('adminChanges.detailTitle')" width="560" @close="detail = null">
    <template v-if="detail">
      <a-descriptions :column="1" size="small" bordered>
        <a-descriptions-item :label="$t('adminChanges.time')">{{ detail.created_at }}</a-descriptions-item>
        <a-descriptions-item :label="$t('adminChanges.actor')">
          {{ detail.actor_user_id || '—' }} ({{ detail.actor_role }})
        </a-descriptions-item>
        <a-descriptions-item :label="$t('adminChanges.action')">{{ detail.action }}</a-descriptions-item>
        <a-descriptions-item :label="$t('adminChanges.target')">{{
          detail.target || '—'
        }}</a-descriptions-item>
        <a-descriptions-item :label="$t('adminChanges.state')">
          <a-tag v-if="isRead(detail.action)" color="blue">{{ $t('adminChanges.readOnly') }}</a-tag>
          <a-tag v-else-if="detail.rolled_back_at" color="default">{{ $t('adminChanges.rolledBack') }}</a-tag>
          <a-tag v-else-if="detail.reversible" color="green">{{ $t('adminChanges.reversible') }}</a-tag>
          <a-tag v-else color="orange">{{ $t('adminChanges.irreversible') }}</a-tag>
        </a-descriptions-item>
      </a-descriptions>

      <h4>{{ $t('adminChanges.before') }}</h4>
      <pre class="params">{{ JSON.stringify(detail.before ?? null, null, 2) }}</pre>
      <h4>{{ $t('adminChanges.after') }}</h4>
      <pre class="params">{{ JSON.stringify(detail.after ?? null, null, 2) }}</pre>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { computed, onMounted, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import AppListPage from '@/components/AppListPage.vue'
import * as adminChangesApi from '@/api/adminChanges'
import { errorMessage } from '@/utils/errorMessage'
import type { AdminChange } from '@/types/adminChange'

const { t } = useI18n()

/** 与后端 §22.1 的 action 词表一致。 */
const ACTIONS = [
  'user.create',
  'user.role',
  'user.delete',
  'role_grants.replace',
  'settings.update',
  'datasource.create',
  'datasource.update',
  'datasource.status',
  'datasource.delete',
  'tool_policy.update',
  'tenant.create',
  'tenant.update',
  'tenant.delete',
  'api_key.create',
  'api_key.revoke',
  'mcp_external.create',
  'mcp_external.delete',
  'platform.tenant_overview',
  'admin_change.rollback',
]

/**
 * 读操作：进变更日志只为留痕（§29.4），不改变任何状态，也不可回滚。与「不可回滚
 * 的写」区分开，否则运维会以为回滚能力丢了。
 */
const READ_ACTIONS = new Set(['platform.tenant_overview'])

function isRead(action: string): boolean {
  return READ_ACTIONS.has(action)
}

const items = ref<AdminChange[]>([])
const total = ref(0)
const loading = ref(false)
const error = ref('')
const page = ref(1)
const pageSize = ref(20)
const action = ref<string>()
const detail = ref<AdminChange | null>(null)

const pagination = computed(() => ({
  current: page.value,
  pageSize: pageSize.value,
  total: total.value,
  showSizeChanger: true,
  showTotal: (count: number) => `${count}`,
}))

async function load() {
  loading.value = true
  error.value = ''
  try {
    const res = await adminChangesApi.list({
      action: action.value,
      page: page.value,
      page_size: pageSize.value,
    })
    items.value = res.items
    total.value = res.total
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

function onSearch() {
  page.value = 1
  load()
}

function onTableChange(pager: any) {
  page.value = pager.current
  pageSize.value = pager.pageSize
  load()
}

function openDetail(record: AdminChange) {
  detail.value = record
}

function renderPair(record: AdminChange) {
  return JSON.stringify({ before: record.before, after: record.after }, null, 2)
}

async function onRollback(record: AdminChange) {
  try {
    await adminChangesApi.rollback(record.id)
    message.success(t('adminChanges.rollbackSuccess'))
    load()
  } catch (e) {
    message.error(`${t('adminChanges.rollbackFailed')}: ${errorMessage(e)}`)
    load()
  }
}

onMounted(load)
</script>

<style scoped>
.actor-role {
  margin-left: 4px;
  color: rgb(0 0 0 / 45%);
}

.params {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 8px 12px;
  font-size: 12px;
  white-space: pre-wrap;
  word-break: break-all;
}

h4 {
  margin: 16px 0 8px;
}
</style>
