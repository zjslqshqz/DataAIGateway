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
    <a-table-column key="created_at" :title="$t('platform.createdAt')">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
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
    <a-table-column key="actions" :title="$t('common.actions')" :width="120">
      <template #default="{ record }">
        <a data-testid="platform-support" @click="openSupport(record)">
          {{ $t('support.open') }}
        </a>
      </template>
    </a-table-column>

    <template #empty>{{ $t('platform.empty') }}</template>
  </AppListPage>

  <a-modal
    v-model:open="supportOpen"
    :title="$t('support.openTitle', { tenant: supportTarget?.tenant_id ?? '' })"
    :confirm-loading="opening"
    :ok-text="$t('support.open')"
    :cancel-text="$t('common.cancel')"
    @ok="submitSupport"
  >
    <a-alert type="warning" show-icon :message="$t('support.hint')" />
    <a-form layout="vertical" class="support-form">
      <a-form-item :label="$t('support.ttl')">
        <a-select v-model:value="supportTtl" data-testid="support-ttl" style="width: 180px">
          <a-select-option :value="900">{{ $t('support.ttl15') }}</a-select-option>
          <a-select-option :value="1800">{{ $t('support.ttl30') }}</a-select-option>
          <a-select-option :value="3600">{{ $t('support.ttl60') }}</a-select-option>
        </a-select>
      </a-form-item>
      <a-form-item :label="$t('support.reason')">
        <a-textarea
          v-model:value="supportReason"
          data-testid="support-reason"
          :rows="3"
          :placeholder="$t('support.reasonPlaceholder')"
        />
      </a-form-item>
    </a-form>
  </a-modal>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import type { AxiosError } from 'axios'
import AppListPage from '@/components/AppListPage.vue'
import { useTableQuery } from '@/composables/useTableQuery'
import * as platformApi from '@/api/platform'
import * as supportApi from '@/api/support'
import { saveSupportSession } from '@/utils/supportSession'
import type { TenantOverview } from '@/types/platform'

const { t } = useI18n()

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

/** §30 支持访问：只读窗口，开完由顶部横幅接管（剩余时间 + 结束）。 */
const supportOpen = ref(false)
const supportTarget = ref<TenantOverview | null>(null)
const supportReason = ref('')
const supportTtl = ref(900)
const opening = ref(false)

function openSupport(record: TenantOverview) {
  supportTarget.value = record
  supportReason.value = ''
  supportTtl.value = 900
  supportOpen.value = true
}

async function submitSupport() {
  const target = supportTarget.value
  if (!target) return
  if (supportReason.value.trim().length < 8) {
    message.warning(t('support.reasonTooShort'))
    return
  }
  opening.value = true
  try {
    const session = await supportApi.open({
      tenant_id: target.tenant_id,
      reason: supportReason.value.trim(),
      ttl_secs: supportTtl.value,
    })
    saveSupportSession({
      id: session.id,
      targetTenant: session.target_tenant,
      expiresAt: session.expires_at,
    })
    supportOpen.value = false
    message.success(t('support.opened'))
  } catch {
    // 400（理由 / TTL / 未知租户）与 403 已由拦截器提示，保留弹窗让用户修正
  } finally {
    opening.value = false
  }
}
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}

.support-form {
  margin-top: 16px;
}
</style>
