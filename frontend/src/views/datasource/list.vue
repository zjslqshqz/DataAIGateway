<template>
  <PageContainer :title="$t('datasource.list')">
    <template #extra>
      <a-button type="primary" data-testid="ds-create" @click="openCreate">
        <template #icon><PlusOutlined /></template>
        {{ $t('datasource.create') }}
      </a-button>
    </template>

    <a-form layout="inline" class="search-bar">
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
        <a-input
          v-model:value="query.keyword"
          :placeholder="$t('datasource.keywordPlaceholder')"
          allow-clear
          @press-enter="onSearch"
        />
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
      <a-table-column key="name" :title="$t('datasource.name')" data-index="name" />
      <a-table-column key="type" :title="$t('datasource.type')">
        <template #default="{ record }"
          ><a-tag color="blue">{{ record.db_type }}</a-tag></template
        >
      </a-table-column>
      <a-table-column key="host" :title="$t('datasource.host')" data-index="host" />
      <a-table-column key="database" :title="$t('datasource.database')" data-index="database" />
      <a-table-column key="status" :title="$t('datasource.status')">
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
              {{ healthMap[record.id].latency_ms }} {{ $t('dashboard.ms') }}
            </span>
          </template>
          <span v-else>-</span>
        </template>
      </a-table-column>
      <a-table-column key="actions" :title="$t('common.actions')" :width="260">
        <template #default="{ record }">
          <a @click="openDetail(record)">{{ $t('common.detail') }}</a>
          <a-divider type="vertical" />
          <a @click="openEdit(record)">{{ $t('common.edit') }}</a>
          <a-divider type="vertical" />
          <a @click="onTest(record)">{{ $t('datasource.testConnection') }}</a>
          <a-divider type="vertical" />
          <a-popconfirm
            :title="$t('datasource.deleteConfirm', { name: record.name })"
            @confirm="onDelete(record)"
          >
            <a class="danger">{{ $t('common.delete') }}</a>
          </a-popconfirm>
        </template>
      </a-table-column>
    </a-table>

    <DataSourceForm v-model:open="drawerOpen" :editing="editing" @saved="load" />
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { useRouter } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import PageContainer from '@/layout/PageContainer.vue'
import DataSourceForm from './components/DataSourceForm/index.vue'
import { useDataSourceStore } from '@/stores/datasource'
import * as dsApi from '@/api/datasource'
import type { DataSource, DataSourceHealth, DataSourceType } from '@/types/datasource'

const TYPES: DataSourceType[] = ['postgres', 'mysql', 'sqlite']

const { t } = useI18n()
const store = useDataSourceStore()
const router = useRouter()

const drawerOpen = ref(false)
const editing = ref<DataSource | null>(null)
const healthMap = reactive<Record<string, DataSourceHealth>>({})
const page = ref(1)
const pageSize = ref(20)
const query = reactive<dsApi.DataSourceQuery>({ type: undefined, status: undefined, keyword: '' })

const pagination = computed(() => ({
  current: page.value,
  pageSize: pageSize.value,
  total: store.total,
  showSizeChanger: true,
}))

function load() {
  store.fetchList({ ...query, page: page.value, page_size: pageSize.value })
}
function onSearch() {
  page.value = 1
  load()
}
function onReset() {
  query.type = undefined
  query.status = undefined
  query.keyword = ''
  page.value = 1
  load()
}
function onTableChange(p: any) {
  page.value = p.current
  pageSize.value = p.pageSize
  load()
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
  }
  if (healthy) message.success(t('datasource.testSuccess'))
  else message.error(res.error || t('datasource.testFailed'))
}
async function onDelete(record: DataSource) {
  await store.remove(record.id)
  message.success(t('common.delete'))
  load()
}

onMounted(load)
</script>

<style scoped>
.search-bar {
  margin-bottom: 16px;
}

.latency {
  margin-left: 8px;
  color: rgb(0 0 0 / 45%);
}

.danger {
  color: #ff4d4f;
}
</style>
