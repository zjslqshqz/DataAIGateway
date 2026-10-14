<template>
  <PageContainer :title="$t('audit.title')">
    <template #extra>
      <a-button @click="onExport">{{ $t('audit.export') }}</a-button>
    </template>

    <a-form layout="inline" class="search-bar">
      <a-form-item :label="$t('audit.timeRange')">
        <a-range-picker v-model:value="range" show-time />
      </a-form-item>
      <a-form-item>
        <a-input v-model:value="query.tool" :placeholder="$t('audit.toolPlaceholder')" allow-clear />
      </a-form-item>
      <a-form-item>
        <a-select
          v-model:value="query.status"
          style="width: 140px"
          :placeholder="$t('audit.statusPlaceholder')"
          allow-clear
        >
          <a-select-option v-for="s in AUDIT_STATUSES" :key="s.value" :value="s.value">
            {{ $t(s.labelKey) }}
          </a-select-option>
        </a-select>
      </a-form-item>
      <a-form-item>
        <a-button type="primary" @click="onSearch">{{ $t('common.search') }}</a-button>
        <a-button style="margin-left: 8px" @click="onReset">{{ $t('common.reset') }}</a-button>
      </a-form-item>
    </a-form>

    <a-table
      :data-source="store.list"
      :loading="store.loading"
      row-key="id"
      :pagination="pagination"
      @change="onTableChange"
    >
      <a-table-column key="created_at" :title="$t('audit.time')" data-index="created_at" />
      <a-table-column key="tenant_id" :title="$t('audit.tenant')" data-index="tenant_id" />
      <a-table-column key="user_id" :title="$t('audit.userId')" data-index="user_id" />
      <a-table-column key="tool_name" :title="$t('audit.toolName')" data-index="tool_name" />
      <a-table-column key="datasource_id" :title="$t('audit.datasource')" data-index="datasource_id" />
      <a-table-column key="duration_ms" :title="$t('audit.duration')">
        <template #default="{ record }">{{ record.duration_ms }}ms</template>
      </a-table-column>
      <a-table-column key="result_rows" :title="$t('audit.rows')" data-index="result_rows" />
      <a-table-column key="status" :title="$t('audit.status')">
        <template #default="{ record }">
          <a-tag :color="auditStatusColor(record.status)">
            {{ $t(auditStatusLabelKey(record.status)) }}
          </a-tag>
        </template>
      </a-table-column>
      <a-table-column key="actions" :title="$t('common.actions')">
        <template #default="{ record }">
          <a-button size="small" data-testid="audit-replay" @click="onReplay(record)">
            {{ $t('audit.replay') }}
          </a-button>
        </template>
      </a-table-column>
      <template #expandedRowRender="{ record }">
        <pre class="params">{{ JSON.stringify(record.params, null, 2) }}</pre>
      </template>
    </a-table>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { useRouter } from 'vue-router'
import PageContainer from '@/layout/PageContainer.vue'
import * as auditApi from '@/api/audit'
import { useAuditStore } from '@/stores/audit'
import { AUDIT_STATUSES, auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'
import type { AuditLog } from '@/types/audit'

const router = useRouter()
const store = useAuditStore()
const range = ref<any>(null)
const page = ref(1)
const pageSize = ref(20)
const query = reactive<{ tool?: string; status?: string }>({})

const pagination = computed(() => ({
  current: page.value,
  pageSize: pageSize.value,
  total: store.total,
  showSizeChanger: true,
  showTotal: (total: number) => `${total}`,
}))

function buildParams(): auditApi.AuditQuery {
  const params: auditApi.AuditQuery = {
    ...query,
    page: page.value,
    page_size: pageSize.value,
  }
  if (range.value?.[0]) params.from = range.value[0].toISOString()
  if (range.value?.[1]) params.to = range.value[1].toISOString()
  return params
}

function load() {
  store.fetchList(buildParams())
}
function onSearch() {
  page.value = 1
  load()
}
function onReset() {
  range.value = null
  query.tool = undefined
  query.status = undefined
  page.value = 1
  load()
}
function onTableChange(p: any) {
  page.value = p.current
  pageSize.value = p.pageSize
  load()
}

async function onExport() {
  const blob = await auditApi.exportLogs(buildParams())
  const url = URL.createObjectURL(blob as unknown as Blob)
  const a = document.createElement('a')
  a.href = url
  a.download = `audit-logs-${Date.now()}.csv`
  a.click()
  URL.revokeObjectURL(url)
}

onMounted(load)

/** 一键把审计记录回放到调用面板（§2.6）：带上工具名与参数，由 mcp-tools 预填。 */
function onReplay(record: AuditLog) {
  const query: Record<string, string> = { tool: record.tool_name }
  if (record.params && typeof record.params === 'object') {
    query.args = JSON.stringify(record.params)
  }
  router.push({ path: '/mcp-tools', query })
}
</script>

<style scoped>
.search-bar {
  margin-bottom: 16px;
}

.params {
  background: rgb(0 0 0 / 4%);
  border-radius: 4px;
  padding: 12px;
  font-size: 12px;
  margin: 0;
}
</style>
