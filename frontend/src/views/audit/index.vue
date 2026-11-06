<template>
  <AppListPage
    :title="$t('audit.title')"
    :data-source="store.list"
    :loading="store.loading"
    :error="store.error"
    row-key="id"
    :pagination="pagination"
    scroll-x="max-content"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-button :loading="exporting" data-testid="audit-export" @click="onExport">
        {{ exporting ? $t('audit.exporting') : $t('audit.export') }}
      </a-button>
    </template>

    <template #filters>
      <a-form layout="inline">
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
          <a-select
            v-model:value="query.datasource_id"
            style="width: 180px"
            data-testid="audit-datasource"
            :placeholder="$t('audit.datasourcePlaceholder')"
            allow-clear
          >
            <a-select-option v-for="ds in datasources" :key="ds.id" :value="ds.id">
              {{ ds.name }}
            </a-select-option>
          </a-select>
        </a-form-item>
        <a-form-item>
          <a-button type="primary" @click="onSearch">{{ $t('common.search') }}</a-button>
          <a-button style="margin-left: 8px" @click="onReset">{{ $t('common.reset') }}</a-button>
        </a-form-item>
      </a-form>
    </template>

    <template #empty>
      <a-empty :description="$t('audit.emptyHint')">
        <a-button @click="onReset">{{ $t('common.reset') }}</a-button>
      </a-empty>
    </template>

    <a-table-column key="created_at" :title="$t('audit.time')" :sorter="true">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
    <a-table-column key="tenant_id" :title="$t('audit.tenant')" data-index="tenant_id" />
    <a-table-column key="username" :title="$t('audit.user')">
      <template #default="{ record }">
        <span :title="record.username ? undefined : record.user_id || ''">
          {{ record.username || '—' }}
        </span>
      </template>
    </a-table-column>
    <a-table-column key="tool_name" :title="$t('audit.toolName')" data-index="tool_name" :sorter="true" />
    <a-table-column key="datasource_id" :title="$t('audit.datasource')" data-index="datasource_id" />
    <a-table-column key="duration_ms" :title="$t('audit.duration')" data-index="duration_ms" :sorter="true">
      <template #default="{ record }">{{ record.duration_ms }} {{ $t('common.ms') }}</template>
    </a-table-column>
    <a-table-column key="result_rows" :title="$t('audit.rows')" data-index="result_rows" :sorter="true" />
    <a-table-column key="status" :title="$t('audit.status')" data-index="status" :sorter="true">
      <template #default="{ record }">
        <StatusTag :color="auditStatusColor(record.status)" :label="$t(auditStatusLabelKey(record.status))" />
      </template>
    </a-table-column>
    <a-table-column key="error_reason" :title="$t('audit.errorReason')">
      <template #default="{ record }">
        <a-tooltip v-if="record.error_reason" :title="record.error_reason">
          <span class="reason">{{ record.error_reason }}</span>
        </a-tooltip>
        <span v-else>—</span>
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')">
      <template #default="{ record }">
        <a-button size="small" @click="openDetail(record)">{{ $t('audit.detail') }}</a-button>
        <a-button size="small" style="margin-left: 8px" data-testid="audit-replay" @click="onReplay(record)">
          {{ $t('audit.replay') }}
        </a-button>
      </template>
    </a-table-column>

    <template #expandedRowRender="{ record }">
      <pre class="params">{{ JSON.stringify(record.params, null, 2) }}</pre>
    </template>
  </AppListPage>

  <a-drawer :open="!!detail" :title="$t('audit.detailTitle')" width="480" @close="detail = null">
    <template v-if="detail">
      <a-descriptions :column="1" size="small" bordered>
        <a-descriptions-item :label="$t('audit.time')">{{ detail.created_at }}</a-descriptions-item>
        <a-descriptions-item :label="$t('audit.tenant')">{{ detail.tenant_id }}</a-descriptions-item>
        <a-descriptions-item :label="$t('audit.user')">
          {{ detail.username || '—' }}
          <span v-if="!detail.username && detail.user_id" class="user-id">({{ detail.user_id }})</span>
        </a-descriptions-item>
        <a-descriptions-item :label="$t('audit.errorReason')">
          {{ detail.error_reason || '—' }}
        </a-descriptions-item>
        <a-descriptions-item :label="$t('audit.toolName')">{{ detail.tool_name }}</a-descriptions-item>
        <a-descriptions-item :label="$t('audit.datasource')">
          {{ detail.datasource_id || '-' }}
        </a-descriptions-item>
        <a-descriptions-item :label="$t('audit.duration')">
          {{ detail.duration_ms ?? '-' }} {{ $t('common.ms') }}
        </a-descriptions-item>
        <a-descriptions-item :label="$t('audit.rows')">{{ detail.result_rows ?? '-' }}</a-descriptions-item>
        <a-descriptions-item :label="$t('audit.status')">
          <StatusTag
            :color="auditStatusColor(detail.status)"
            :label="$t(auditStatusLabelKey(detail.status))"
          />
        </a-descriptions-item>
      </a-descriptions>

      <a-timeline class="detail-timeline">
        <a-timeline-item :color="auditStatusColor(detail.status)">
          <b>{{ $t('audit.callIssued') }}</b>
          <pre class="params">{{ JSON.stringify(detail.params ?? {}, null, 2) }}</pre>
        </a-timeline-item>
        <a-timeline-item :color="auditStatusColor(detail.status)">
          <b>{{ $t(auditStatusLabelKey(detail.status)) }}</b>
          <div class="detail-meta">
            {{ detail.result_rows ?? 0 }} {{ $t('common.rows') }} · {{ detail.duration_ms ?? 0 }}
            {{ $t('common.ms') }}
          </div>
        </a-timeline-item>
      </a-timeline>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { computed, onMounted, reactive, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import AppListPage from '@/components/AppListPage.vue'
import { useServerSort } from '@/composables/useTableQuery'
import StatusTag from '@/components/StatusTag.vue'
import * as auditApi from '@/api/audit'
import * as datasourceApi from '@/api/datasource'
import { useAuditStore } from '@/stores/audit'
import { AUDIT_STATUSES, auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'
import type { AuditLog } from '@/types/audit'
import type { DataSource } from '@/types/datasource'

const { t } = useI18n()
const route = useRoute()
const router = useRouter()
const store = useAuditStore()
/** 导出进行中：按钮转圈并禁用重复点击（optimization-plan §3.3 导出进度）。 */
const exporting = ref(false)
const range = ref<any>(null)
/** 由仪表盘下钻带入的时间窗（`/audit?from=&to=`）；选择器为空时优先生效。 */
const presetFrom = ref<string>()
const presetTo = ref<string>()
const page = ref(1)
const pageSize = ref(20)
/** 服务端排序（§2.1）：只有白名单列加了 sorter: true。 */
const { sort: sortState, applySorter } = useServerSort()
const query = reactive<{ tool?: string; status?: string; datasource_id?: string }>({})
/** 数据源筛选下拉（§19.4 #5）：与服务端 datasource_id 精确匹配。 */
const datasources = ref<DataSource[]>([])
/** 详情抽屉当前记录；null 即关闭。 */
const detail = ref<AuditLog | null>(null)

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
    ...sortState.value,
    page: page.value,
    page_size: pageSize.value,
  }
  const from = range.value?.[0] ? range.value[0].toISOString() : presetFrom.value
  const to = range.value?.[1] ? range.value[1].toISOString() : presetTo.value
  if (from) params.from = from
  if (to) params.to = to
  return params
}

function load() {
  // store 记录 error 后重抛；这里吞掉避免未处理拒绝，UI 走 store.error + @retry
  store.fetchList(buildParams()).catch(() => undefined)
}
function onSearch() {
  page.value = 1
  load()
}
function onReset() {
  range.value = null
  presetFrom.value = undefined
  presetTo.value = undefined
  query.tool = undefined
  query.status = undefined
  query.datasource_id = undefined
  page.value = 1
  load()
}
function onTableChange(p: any, _filters: unknown, sorter: unknown) {
  // 翻页 / 改页大小 / 排序变化都重新拉取；排序变化回到第 1 页（§2.1）
  const sortChanged = applySorter(sorter)
  const pagingChanged = p.current !== page.value || p.pageSize !== pageSize.value
  page.value = sortChanged ? 1 : p.current
  pageSize.value = p.pageSize
  if (sortChanged || pagingChanged) load()
}

async function onExport() {
  exporting.value = true
  try {
    const blob = await auditApi.exportLogs(buildParams())
    const url = URL.createObjectURL(blob as unknown as Blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `audit-logs-${Date.now()}.csv`
    a.click()
    URL.revokeObjectURL(url)
    message.success(t('audit.exportSuccess'))
  } catch {
    message.error(t('audit.exportFailed'))
  } finally {
    exporting.value = false
  }
}

async function loadDatasources() {
  try {
    const page = await datasourceApi.list({ page: 1, page_size: 100 })
    datasources.value = page.items
  } catch {
    // 下拉失败不影响审计列表；筛选仍可手动留空。
    datasources.value = []
  }
}

onMounted(() => {
  loadDatasources()
  const { from, to } = route.query
  if (typeof from === 'string') presetFrom.value = from
  if (typeof to === 'string') presetTo.value = to
  load()
})

/** 一键把审计记录回放到调用面板（§2.6）：带上工具名与参数，由 mcp-tools 预填。 */
function onReplay(record: AuditLog) {
  const query: Record<string, string> = { tool: record.tool_name }
  if (record.params && typeof record.params === 'object') {
    query.args = JSON.stringify(record.params)
  }
  router.push({ path: '/mcp-tools', query })
}

function openDetail(record: AuditLog) {
  detail.value = record
}
</script>

<style scoped>
.reason {
  display: inline-block;
  max-width: 260px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}

.user-id {
  color: rgb(0 0 0 / 45%);
}

.params {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 12px;
  font-size: 12px;
  overflow: auto;
}

.detail-timeline {
  margin-top: 16px;
}

.detail-meta {
  color: var(--app-text-tertiary);
  font-size: 12px;
}
</style>
