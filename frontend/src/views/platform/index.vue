<template>
  <a-result
    v-if="forbidden"
    status="403"
    :title="$t('platform.forbidden')"
    :sub-title="$t('platform.forbiddenHint')"
  />
  <AppListPage
    v-else
    :title="$t('platform.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="tenant_id"
    size="small"
    :pagination="pagination"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-select v-model:value="days" style="width: 150px" data-testid="platform-days" @change="onDaysChange">
        <a-select-option :value="7">{{ $t('platform.days7') }}</a-select-option>
        <a-select-option :value="30">{{ $t('platform.days30') }}</a-select-option>
        <a-select-option :value="90">{{ $t('platform.days90') }}</a-select-option>
      </a-select>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon :message="$t('platform.hint')">
        <template #description>
          {{ $t('platform.hintDetail', { from: windowFrom, to: windowTo }) }}
        </template>
      </a-alert>
    </template>

    <a-table-column key="tenant_id" :title="$t('platform.tenant')">
      <template #default="{ record }">
        <span data-testid="platform-tenant">{{ record.tenant_id }}</span>
      </template>
    </a-table-column>
    <a-table-column key="name" :title="$t('platform.name')" data-index="name" />
    <a-table-column key="created_at" :title="$t('platform.createdAt')" data-index="created_at" />
    <a-table-column key="datasources" :title="$t('platform.datasources')" data-index="datasources" />
    <a-table-column key="users" :title="$t('platform.users')" data-index="users" />
    <a-table-column key="api_keys" :title="$t('platform.apiKeys')" data-index="api_keys" />
    <a-table-column key="mcp_targets" :title="$t('platform.mcpTargets')" data-index="mcp_targets" />
    <a-table-column key="calls" :title="$t('platform.calls')">
      <template #default="{ record }">{{ record.usage?.calls ?? 0 }}</template>
    </a-table-column>
    <a-table-column key="last_admin_change_at" :title="$t('platform.lastChange')">
      <template #default="{ record }">{{ record.last_admin_change_at || '—' }}</template>
    </a-table-column>

    <template #empty>{{ $t('platform.empty') }}</template>
  </AppListPage>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import type { AxiosError } from 'axios'
import AppListPage from '@/components/AppListPage.vue'
import { useTableQuery } from '@/composables/useTableQuery'
import * as platformApi from '@/api/platform'
import type { TenantOverview } from '@/types/platform'

/** 统计窗口（§29.2：1..=90，缺省 7）。 */
const days = ref(7)
/** 非平台运维（非 default 租户）会拿到 403——那是权限边界，不是加载失败。 */
const forbidden = ref(false)
const windowFrom = ref('')
const windowTo = ref('')

const { rows, page, loading, error, pagination, load, onTableChange } = useTableQuery<TenantOverview>({
  fetch: async ({ page, page_size }) => {
    try {
      const res = await platformApi.tenantsOverview({
        days: days.value,
        page,
        page_size,
      })
      forbidden.value = false
      windowFrom.value = res.from
      windowTo.value = res.to
      return { items: res.items, total: res.total }
    } catch (e) {
      if ((e as AxiosError)?.response?.status === 403) forbidden.value = true
      throw e
    }
  },
})

function onDaysChange() {
  page.value = 1
  void load()
}
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}
</style>
