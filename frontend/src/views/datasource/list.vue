<template>
  <AppListPage
    :title="$t('datasource.list')"
    :data-source="store.list"
    :loading="store.loading"
    :error="store.error"
    row-key="id"
    :pagination="pagination"
    :row-selection="rowSelection"
    scroll-x="max-content"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-space>
        <a-tooltip :title="$t('datasource.refreshHealthHint')">
          <a-button data-testid="ds-refresh-health" :loading="refreshing" @click="onRefresh">
            <template #icon><ReloadOutlined /></template>
            {{ $t('datasource.refreshHealth') }}
          </a-button>
        </a-tooltip>
        <a-button type="primary" data-testid="ds-create" @click="openCreate">
          <template #icon><PlusOutlined /></template>
          {{ $t('datasource.create') }}
        </a-button>
      </a-space>
    </template>

    <template #filters>
      <a-form layout="inline">
        <a-form-item>
          <a-select
            v-model:value="query.type"
            style="width: 140px"
            :placeholder="$t('datasource.allTypes')"
            allow-clear
          >
            <a-select-option v-for="tp in TYPES" :key="tp" :value="tp">{{ tp }}</a-select-option>
          </a-select>
        </a-form-item>
        <a-form-item>
          <a-select
            v-model:value="query.status"
            style="width: 140px"
            :placeholder="$t('datasource.allStatus')"
            allow-clear
          >
            <a-select-option value="enabled">{{ $t('common.enabled') }}</a-select-option>
            <a-select-option value="disabled">{{ $t('common.disabled') }}</a-select-option>
          </a-select>
        </a-form-item>
        <a-form-item>
          <a-select
            v-model:value="tagFilter"
            mode="multiple"
            style="min-width: 180px; max-width: 260px"
            data-testid="ds-tag-filter"
            :placeholder="$t('datasource.tagsFilter')"
            :options="tagOptions"
            allow-clear
          />
        </a-form-item>
        <a-form-item>
          <a-input
            v-model:value="query.keyword"
            :placeholder="$t('datasource.keywordPlaceholder')"
            allow-clear
            @press-enter="onSearch"
          />
        </a-form-item>
        <a-form-item>
          <a-button type="primary" data-testid="ds-search" @click="onSearch">
            {{ $t('common.search') }}
          </a-button>
          <a-button style="margin-left: 8px" @click="onReset">{{ $t('common.reset') }}</a-button>
        </a-form-item>
      </a-form>
    </template>

    <template #prepend>
      <div v-if="selectedKeys.length" class="bulk-bar">
        <span class="bulk-count">{{ $t('datasource.selectedCount', { n: selectedKeys.length }) }}</span>
        <a-button size="small" :loading="bulkBusy" @click="bulkStatus('enabled')">
          {{ $t('common.enabled') }}
        </a-button>
        <a-button size="small" :loading="bulkBusy" @click="bulkStatus('disabled')">
          {{ $t('common.disabled') }}
        </a-button>
        <a-popconfirm
          :title="$t('datasource.bulkDeleteConfirm', { n: selectedKeys.length })"
          @confirm="bulkDelete"
        >
          <a-button size="small" danger :loading="bulkBusy">{{ $t('common.delete') }}</a-button>
        </a-popconfirm>
        <a-button size="small" type="link" @click="selectedKeys = []">
          {{ $t('datasource.clearSelection') }}
        </a-button>
      </div>
    </template>

    <template #empty>
      <a-empty :description="$t('datasource.emptyHint')">
        <a-button type="primary" data-testid="ds-empty-create" @click="openCreate">
          <template #icon><PlusOutlined /></template>
          {{ $t('datasource.create') }}
        </a-button>
      </a-empty>
    </template>

    <a-table-column key="name" :title="$t('datasource.name')" data-index="name" :sorter="true" />
    <a-table-column key="db_type" :title="$t('datasource.type')" data-index="db_type" :sorter="true">
      <template #default="{ record }"
        ><a-tag color="blue">{{ record.db_type }}</a-tag></template
      >
    </a-table-column>
    <a-table-column key="tags" :title="$t('datasource.tags')" :width="200">
      <template #default="{ record }">
        <a-tag v-for="tag in record.tags ?? []" :key="tag">{{ tag }}</a-tag>
        <span v-if="!(record.tags ?? []).length">-</span>
      </template>
    </a-table-column>
    <a-table-column key="host" :title="$t('datasource.host')" data-index="host" />
    <a-table-column key="database" :title="$t('datasource.database')" data-index="database" />
    <a-table-column key="status" :title="$t('datasource.status')" data-index="status" :sorter="true">
      <template #default="{ record }">
        <a-switch :checked="record.status === 'enabled'" @change="() => onToggle(record)" />
      </template>
    </a-table-column>
    <a-table-column key="health" :title="$t('datasource.health')">
      <template #default="{ record }">
        <template v-if="healthMap[record.id]">
          <a-tooltip v-if="healthMap[record.id].error" :title="healthMap[record.id].error">
            <a-badge
              :status="healthMap[record.id].healthy ? 'success' : 'error'"
              :text="healthMap[record.id].healthy ? $t('dashboard.healthy') : $t('dashboard.unhealthy')"
            />
          </a-tooltip>
          <a-badge
            v-else
            :status="healthMap[record.id].healthy ? 'success' : 'error'"
            :text="healthMap[record.id].healthy ? $t('dashboard.healthy') : $t('dashboard.unhealthy')"
          />
          <span v-if="healthMap[record.id].latency_ms != null" class="latency">
            {{ healthMap[record.id].latency_ms }} {{ $t('common.ms') }}
          </span>
        </template>
        <span v-else>-</span>
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="330">
      <template #default="{ record }">
        <a @click="openDetail(record)">{{ $t('common.detail') }}</a>
        <a-divider type="vertical" />
        <a @click="openEdit(record)">{{ $t('common.edit') }}</a>
        <a-divider type="vertical" />
        <a @click="onTest(record)">{{ $t('datasource.testConnection') }}</a>
        <a-divider type="vertical" />
        <a data-testid="ds-docs" @click="openDocs(record)">{{ $t('docs.entry') }}</a>
        <a-divider type="vertical" />
        <a data-testid="ds-mask" @click="openMasks(record)">{{ $t('masks.entry') }}</a>
        <a-divider type="vertical" />
        <a-popconfirm
          :title="$t('datasource.deleteConfirm', { name: record.name })"
          @confirm="onDelete(record)"
        >
          <a class="danger">{{ $t('common.delete') }}</a>
        </a-popconfirm>
      </template>
    </a-table-column>
  </AppListPage>
  <DataSourceForm v-model:open="drawerOpen" :editing="editing" @saved="load" />
  <ColumnMaskDrawer
    v-model:open="maskOpen"
    :source-id="maskRecord?.id ?? ''"
    :source-name="maskRecord?.name ?? ''"
  />
  <DatasourceDocDrawer
    v-model:open="docOpen"
    :source-id="docRecord?.id ?? ''"
    :source-name="docRecord?.name ?? ''"
  />
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { useRouter } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined, ReloadOutlined } from '@ant-design/icons-vue'
import AppListPage from '@/components/AppListPage.vue'
import { useServerSort } from '@/composables/useTableQuery'
import DataSourceForm from './components/DataSourceForm/index.vue'
import ColumnMaskDrawer from './components/ColumnMaskDrawer.vue'
import DatasourceDocDrawer from './components/DatasourceDocDrawer.vue'
import { useDataSourceStore } from '@/stores/datasource'
import * as dsApi from '@/api/datasource'
import { listTags } from '@/api/tags'
import { mysqlLacksReadonlyTxn } from '@/utils/dbVersion'
import type { DataSource, DataSourceHealth, DataSourceStatus, DataSourceType } from '@/types/datasource'

const TYPES: DataSourceType[] = ['postgres', 'mysql', 'sqlite']

const { t } = useI18n()
const store = useDataSourceStore()
const router = useRouter()

const drawerOpen = ref(false)
const editing = ref<DataSource | null>(null)
const maskOpen = ref(false)
const maskRecord = ref<DataSource | null>(null)
const docOpen = ref(false)
const docRecord = ref<DataSource | null>(null)
const healthMap = reactive<Record<string, DataSourceHealth>>({})
const page = ref(1)
const pageSize = ref(20)
/** 服务端排序（§2.1）：只有白名单列加了 sorter: true。 */
const { sort: sortState, applySorter } = useServerSort()
const query = reactive<dsApi.DataSourceQuery>({ type: undefined, status: undefined, keyword: '' })
const tagFilter = ref<string[]>([])
const tagOptions = ref<{ label: string; value: string }[]>([])
/** 批量操作勾选的行 id。 */
const selectedKeys = ref<string[]>([])
const bulkBusy = ref(false)
/** 手动刷新（重拉列表 + 重测当前页健康度）进行中。 */
const refreshing = ref(false)

const rowSelection = computed(() => ({
  selectedRowKeys: selectedKeys.value,
  onChange: (keys: unknown) => {
    selectedKeys.value = keys as string[]
  },
}))

const pagination = computed(() => ({
  current: page.value,
  pageSize: pageSize.value,
  total: store.total,
  showSizeChanger: true,
}))

function load() {
  // store 记录 error 后重抛；这里吞掉避免未处理拒绝，UI 走 store.error + @retry
  return store
    .fetchList({ ...query, ...sortState.value, page: page.value, page_size: pageSize.value })
    .catch(() => undefined)
}
function onSearch() {
  query.tags = tagFilter.value.length ? tagFilter.value.join(',') : undefined
  page.value = 1
  load()
}
function onReset() {
  query.type = undefined
  query.status = undefined
  query.keyword = ''
  tagFilter.value = []
  query.tags = undefined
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
function openCreate() {
  editing.value = null
  drawerOpen.value = true
}
function openEdit(record: DataSource) {
  editing.value = record
  drawerOpen.value = true
}
function openDetail(record: DataSource) {
  router.push(`/datasource/${record.id}`)
}

async function onToggle(record: DataSource) {
  await store.toggleStatus(record)
}
async function onTest(record: DataSource) {
  const res = await dsApi.testConnection(record.id)
  const healthy = res.status === 'healthy'
  healthMap[record.id] = {
    datasource_id: record.id,
    healthy,
    latency_ms: res.latency_ms ?? undefined,
    error: res.error ?? undefined,
    server_version: res.server_version ?? undefined,
  }
  const version = res.server_version?.trim()
  if (healthy) {
    message.success(
      version ? t('datasource.testSuccessWithVersion', { version }) : t('datasource.testSuccess'),
    )
    if (record.db_type === 'mysql' && version && mysqlLacksReadonlyTxn(version)) {
      message.warning(t('datasource.mysqlReadonlyFallback', { version }))
    }
  } else message.error(res.error || t('datasource.testFailed'))
}
async function onDelete(record: DataSource) {
  await store.remove(record.id)
  message.success(t('common.delete'))
  load()
}

/** 批量改状态：逐条调 PATCH（后端按单条语义校验）。 */
async function bulkStatus(status: DataSourceStatus) {
  const n = selectedKeys.value.length
  bulkBusy.value = true
  try {
    await Promise.all(selectedKeys.value.map((id) => dsApi.setStatus(id, status)))
    message.success(t('datasource.bulkDone', { n }))
    selectedKeys.value = []
    load()
  } finally {
    bulkBusy.value = false
  }
}

async function bulkDelete() {
  const n = selectedKeys.value.length
  bulkBusy.value = true
  try {
    await Promise.all(selectedKeys.value.map((id) => dsApi.remove(id)))
    message.success(t('datasource.bulkDone', { n }))
    selectedKeys.value = []
    load()
  } finally {
    bulkBusy.value = false
  }
}

/** 手动刷新：先重拉列表，再对当前页逐行重测连接刷新健康度（optimization-plan §3.3）。 */
async function onRefresh() {
  refreshing.value = true
  try {
    await load()
    // 列表拉取失败时不再误报「已刷新」（store.error 已置位）
    if (store.error) return
    await refreshHealth()
    message.success(t('datasource.healthRefreshed'))
  } finally {
    refreshing.value = false
  }
}

async function refreshHealth() {
  // 后端的 list 已改为健康快照；这里手动刷新时最多 4 个并发 /test，
  // 避免整页几十个一次性连接池同时建立（§48.1）。
  const queue = [...store.list]
  const workers = Array.from({ length: Math.min(4, queue.length) }, async () => {
    for (;;) {
      const record = queue.shift()
      if (!record) return
      try {
        const res = await dsApi.testConnection(record.id)
        healthMap[record.id] = {
          datasource_id: record.id,
          healthy: res.status === 'healthy',
          latency_ms: res.latency_ms ?? undefined,
          error: res.error ?? undefined,
        }
      } catch {
        // 单行检测失败不阻断其它行
      }
    }
  })
  await Promise.all(workers)
}

function openMasks(record: DataSource) {
  maskRecord.value = record
  maskOpen.value = true
}

function openDocs(record: DataSource) {
  docRecord.value = record
  docOpen.value = true
}

async function loadTagOptions() {
  try {
    const res = await listTags()
    tagOptions.value = res.items.map((tag) => ({ label: tag.name, value: tag.name }))
  } catch {
    // 筛选建议失败不影响列表
  }
}

onMounted(() => {
  void loadTagOptions()
  void load()
})
</script>

<style scoped>
.latency {
  margin-left: 8px;
  color: var(--app-text-tertiary);
}

.danger {
  color: var(--app-error);
}

.bulk-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 12px;
}

.bulk-count {
  color: var(--app-text-secondary);
  font-size: 13px;
}
</style>
