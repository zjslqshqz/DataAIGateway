<template>
  <PageContainer :title="$t('menu.sqlEditor')">
    <a-row :gutter="16">
      <a-col :xs="24" :md="7">
        <div class="ds-bar">
          <a-select
            v-model:value="dsId"
            :options="dsOptions"
            :placeholder="$t('sqlEditor.pick')"
            show-search
            option-filter-prop="label"
            style="width: 100%"
            data-testid="sql-editor-datasource"
            @change="onDsChange"
          />
        </div>
        <SchemaBrowser v-if="dsId" :datasource-id="dsId" table-modal tree-max-height="calc(100vh - 360px)" />
        <a-empty v-else :description="$t('sqlEditor.pick')" />
      </a-col>

      <a-col :xs="24" :md="17">
        <a-card :bordered="false" class="surface-card">
          <div v-if="tabs.length" class="sql-tabs" data-testid="sql-editor-tabs">
            <div
              v-for="tab in tabs"
              :key="tab.id"
              class="sql-tab"
              :class="{ active: tab.id === activeTabId }"
              data-testid="sql-editor-tab"
              @click="activateTab(tab.id)"
              @dblclick="startRename(tab)"
            >
              <a-input
                v-if="renamingId === tab.id"
                v-model:value="renameDraft"
                size="small"
                data-testid="sql-editor-tab-rename"
                @press-enter="commitRename(tab)"
                @blur="commitRename(tab)"
                @click.stop
                @keydown.esc.stop.prevent="cancelRename"
              />
              <template v-else>
                <span class="sql-tab-title">{{ tab.title }}</span>
                <span class="sql-tab-close" data-testid="sql-editor-tab-close" @click.stop="closeTab(tab.id)"
                  >×</span
                >
              </template>
            </div>
            <a-button
              size="small"
              data-testid="sql-editor-tab-add"
              :disabled="tabs.length >= SQL_TABS_LIMIT"
              @click="addTab"
            >
              +
            </a-button>
          </div>
          <SqlEditor
            v-model="sql"
            :db-type="dbType"
            :schema="sqlContext?.schema ?? null"
            :default-schema="sqlContext?.defaultSchema ?? null"
            :theme="themeMode"
            :diagnostic="diagnostic"
            :placeholder="$t('sqlEditor.empty')"
            @statement="currentStatement = $event"
          />
          <a-alert
            v-if="writeMode"
            class="error-box"
            type="error"
            show-icon
            :message="$t('sqlEditor.writeModeAlert')"
            data-testid="sql-editor-write-alert"
          />
          <div class="actions">
            <a-switch
              v-if="canWrite"
              v-model:checked="writeMode"
              data-testid="sql-editor-write-mode"
              :checked-children="$t('sqlEditor.write')"
              :un-checked-children="$t('sqlEditor.read')"
              @change="onWriteModeChange"
            />
            <a-tag v-if="writeMode" color="red">{{ $t('sqlEditor.writeMode') }}</a-tag>
            <a-tag
              v-if="!writeMode && precheck.allowed === true"
              color="green"
              data-testid="sql-editor-precheck-ok"
            >
              {{ $t('sqlEditor.precheckPassed') }}
            </a-tag>
            <a-tag
              v-else-if="!writeMode && precheck.allowed === false"
              color="red"
              data-testid="sql-editor-precheck-rejected"
            >
              {{ $t('sqlEditor.precheckRejected') }}
            </a-tag>
            <a-button
              data-testid="sql-editor-run-current"
              :disabled="!dsId || !currentStatement?.trim()"
              @click="runCurrent"
            >
              {{ $t('mcp.runCurrent') }}
            </a-button>
            <a-button
              type="primary"
              data-testid="sql-editor-run"
              :loading="running"
              :disabled="!dsId || !sql.trim()"
              @click="execute"
            >
              {{ $t('sqlEditor.execute') }}
            </a-button>
          </div>

          <a-alert
            v-if="error"
            class="error-box"
            type="error"
            show-icon
            :message="error"
            data-testid="sql-editor-error"
          />

          <template v-if="result">
            <a-divider>{{ $t('mcp.result') }}</a-divider>
            <div class="meta">
              <a-tag v-if="truncated" color="orange">{{ $t('mcp.truncated') }}</a-tag>
              <span>{{ $t('mcp.rows') }}: {{ rowCount ?? 0 }}</span>
              <span v-if="durationMs != null">
                {{ $t('mcp.duration') }}: {{ durationMs }} {{ $t('common.ms') }}
              </span>
              <a-button size="small" @click="onCopy">
                {{ copied ? $t('mcp.copied') : $t('mcp.copy') }}
              </a-button>
            </div>
            <a-table
              v-if="colNames.length"
              size="small"
              :columns="tableColumns"
              :data-source="tableData"
              :pagination="false"
              :scroll="{ x: 'max-content' }"
              data-testid="sql-editor-result-table"
            >
              <template #bodyCell="{ column, record }">
                <span v-if="record[String(column.dataIndex)] === null" class="null">NULL</span>
                <span v-else>{{ record[String(column.dataIndex)] }}</span>
              </template>
            </a-table>
            <pre v-else class="result" data-testid="sql-editor-result">{{ pretty }}</pre>
          </template>
        </a-card>

        <a-card v-if="history.length" size="small" :bordered="false" class="surface-card">
          <template #title>{{ $t('mcp.sqlHistory') }}</template>
          <template #extra>
            <a-button size="small" data-testid="sql-editor-history-clear" @click="clearHistory">
              {{ $t('mcp.sqlHistoryClear') }}
            </a-button>
          </template>
          <a-list size="small" :data-source="history" data-testid="sql-editor-history">
            <template #renderItem="{ item }">
              <a-list-item>
                <div class="history-row">
                  <a-tag :color="item.ok ? 'green' : 'red'">
                    {{ item.ok ? $t('mcp.sqlHistoryOk') : $t('mcp.sqlHistoryError') }}
                  </a-tag>
                  <pre class="history-sql">{{ item.sql }}</pre>
                  <a-button
                    size="small"
                    data-testid="sql-editor-history-reuse"
                    @click="loadHistory(item.sql)"
                  >
                    {{ $t('mcp.sqlHistoryReuse') }}
                  </a-button>
                </div>
              </a-list-item>
            </template>
          </a-list>
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import SchemaBrowser from '@/views/mcp-tools/components/SchemaBrowser/index.vue'
import SqlEditor from '@/components/SqlEditor/index.vue'
import * as dsApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import { useSqlSchema } from '@/composables/useSqlSchema'
import { useAppStore } from '@/stores/app'
import { useUserStore } from '@/stores/user'
import { clearSqlHistory, listSqlHistory, recordSqlHistory, type SqlHistoryEntry } from '@/utils/sqlHistory'
import {
  loadSqlTabs,
  newSqlTab,
  normalizeSqlTabTitle,
  saveSqlTabs,
  SQL_TABS_LIMIT,
  type SqlTab,
} from '@/utils/sqlTabs'
import { errorMessage } from '@/utils/errorMessage'
import type { DataSource, DataSourceType } from '@/types/datasource'
import type { ToolCallResult } from '@/types/mcp'

const { t } = useI18n()
const route = useRoute()
const router = useRouter()
const appStore = useAppStore()
const userStore = useUserStore()
const { context: sqlContext, open: openSchema, requestColumns } = useSqlSchema()

const sources = ref<DataSource[]>([])
const dsId = ref('')
const sql = ref('')
const running = ref(false)
const error = ref('')
const result = ref<ToolCallResult | null>(null)
const copied = ref(false)
const writeMode = ref(false)
const precheck = reactive<{ allowed: boolean | null; reason: string }>({
  allowed: null,
  reason: '',
})
const history = ref<SqlHistoryEntry[]>([])
const tabs = ref<SqlTab[]>([])
const activeTabId = ref('')
const renamingId = ref('')
const renameDraft = ref('')
const currentStatement = ref<string | null>(null)
let precheckTimer: ReturnType<typeof setTimeout> | undefined
let copiedTimer: ReturnType<typeof setTimeout> | undefined
let saveTabsTimer: ReturnType<typeof setTimeout> | undefined

const themeMode = computed(() => appStore.themeMode)
const current = computed(() => sources.value.find((s) => s.id === dsId.value) ?? null)
const dbType = computed<DataSourceType>(() => current.value?.db_type ?? 'postgres')
const canWrite = computed(
  () => Boolean(current.value) && current.value!.readonly === false && current.value!.write_enabled,
)

watch(current, () => {
  if (!canWrite.value) writeMode.value = false
})

function onWriteModeChange(value: boolean | string | number) {
  const on = typeof value === 'boolean' ? value : Boolean(value)
  if (precheckTimer) clearTimeout(precheckTimer)
  precheck.allowed = null
  precheck.reason = ''
  if (!on) schedulePrecheck()
}
const dsOptions = computed(() =>
  sources.value
    .filter((s) => s.status === 'enabled')
    .map((s) => ({ value: s.id, label: `${s.name} (${s.id})` })),
)

const historyScope = computed(() => ({
  tenantId: userStore.userInfo?.tenant_id,
  username: userStore.userInfo?.username,
}))

const payload = computed<unknown>(() => {
  const raw = result.value as Record<string, unknown> | null
  if (!raw) return null
  let value: unknown = raw.content ?? raw
  if (typeof value === 'string') {
    try {
      value = JSON.parse(value)
    } catch {
      /* keep the raw text */
    }
  }
  return value
})

const colNames = computed<string[]>(() => {
  const value = payload.value as Record<string, unknown> | null
  if (!value || !Array.isArray(value.columns)) return []
  return (value.columns as unknown[]).map((c) =>
    typeof c === 'string' ? c : String((c as { name?: unknown })?.name ?? c),
  )
})

const rows = computed<unknown[]>(() => {
  const value = payload.value as Record<string, unknown> | null
  return value && Array.isArray(value.rows) ? (value.rows as unknown[]) : []
})

const tableColumns = computed(() =>
  colNames.value.map((name, i) => ({ title: name, dataIndex: `c${i}`, key: `c${i}` })),
)

const tableData = computed(() =>
  rows.value.map((r, i) => {
    const obj: Record<string, unknown> = { __key: i }
    colNames.value.forEach((_, ci) => {
      obj[`c${ci}`] = Array.isArray(r) ? r[ci] : (r as Record<string, unknown>)?.[colNames.value[ci]]
    })
    return obj
  }),
)

const rowCount = computed(() => rows.value.length)
const truncated = computed(() => Boolean((payload.value as Record<string, unknown>)?.truncated))
const durationMs = computed(() =>
  typeof result.value?.duration_ms === 'number' ? result.value.duration_ms : undefined,
)
const pretty = computed(() => (result.value ? JSON.stringify(payload.value, null, 2) : ''))
const diagnostic = computed(() =>
  precheck.allowed === false ? precheck.reason || t('sqlEditor.precheckRejected') : null,
)

async function loadSources() {
  try {
    const res = await dsApi.list({ page: 1, page_size: 100 })
    sources.value = res.items
    const wanted = typeof route.query.ds === 'string' ? route.query.ds : ''
    const initial =
      wanted && res.items.some((s) => s.id === wanted)
        ? wanted
        : (res.items.find((s) => s.status === 'enabled')?.id ?? '')
    if (initial) {
      dsId.value = initial
      await onDsChange(initial)
    }
  } catch (e) {
    error.value = errorMessage(e)
  }
}

async function onDsChange(value: unknown) {
  const id = typeof value === 'string' ? value : ''
  if (!id) return
  result.value = null
  error.value = ''
  precheck.allowed = null
  precheck.reason = ''
  loadTabs(id)
  void openSchema(id)
  refreshHistory()
  if (route.query.ds !== id) {
    await router.replace({ query: { ...route.query, ds: id } })
  }
}

function loadTabs(id: string) {
  const snapshot = loadSqlTabs(historyScope.value, id)
  tabs.value = snapshot.tabs
  activeTabId.value = snapshot.activeId
  sql.value = snapshot.tabs.find((tab) => tab.id === snapshot.activeId)?.sql ?? ''
  currentStatement.value = null
}

function persistTabs() {
  if (!dsId.value) return
  saveSqlTabs(historyScope.value, dsId.value, tabs.value, activeTabId.value)
}

function schedulePersistTabs() {
  if (saveTabsTimer) clearTimeout(saveTabsTimer)
  saveTabsTimer = setTimeout(persistTabs, 300)
}

function activateTab(id: string) {
  if (renamingId.value) return
  activeTabId.value = id
  sql.value = tabs.value.find((tab) => tab.id === id)?.sql ?? ''
  persistTabs()
}

function addTab() {
  if (tabs.value.length >= SQL_TABS_LIMIT) return
  const tab = newSqlTab(tabs.value)
  tabs.value.push(tab)
  activeTabId.value = tab.id
  sql.value = ''
  persistTabs()
}

function closeTab(id: string) {
  if (tabs.value.length <= 1) return
  const index = tabs.value.findIndex((tab) => tab.id === id)
  tabs.value = tabs.value.filter((tab) => tab.id !== id)
  if (activeTabId.value === id) {
    const next = tabs.value[Math.max(0, index - 1)]
    activeTabId.value = next.id
    sql.value = next.sql
  }
  persistTabs()
}

function startRename(tab: SqlTab) {
  renamingId.value = tab.id
  renameDraft.value = tab.title
}

function commitRename(tab: SqlTab) {
  const target = tabs.value.find((item) => item.id === tab.id)
  if (target) target.title = normalizeSqlTabTitle(renameDraft.value, target.title)
  renamingId.value = ''
  persistTabs()
}

function cancelRename() {
  renamingId.value = ''
}

async function runCurrent() {
  if (!currentStatement.value?.trim()) return
  sql.value = currentStatement.value
  await execute()
}

function refreshHistory() {
  history.value = dsId.value ? listSqlHistory(historyScope.value, dsId.value) : []
}

function loadHistory(text: string) {
  sql.value = text
}

function clearHistory() {
  if (!dsId.value) return
  clearSqlHistory(historyScope.value, dsId.value)
  refreshHistory()
}

function schedulePrecheck() {
  if (precheckTimer) clearTimeout(precheckTimer)
  if (!dsId.value || !sql.value.trim()) {
    precheck.allowed = null
    precheck.reason = ''
    return
  }
  precheckTimer = setTimeout(async () => {
    const id = dsId.value
    const text = sql.value
    try {
      const res = await mcpApi.sqlPrecheck(id, text)
      if (id !== dsId.value || text !== sql.value) return
      precheck.allowed = res.allowed
      precheck.reason = res.reason ?? ''
    } catch (e) {
      precheck.allowed = false
      precheck.reason = errorMessage(e)
    }
  }, 400)
}

watch(sql, (value) => {
  const activeTab = tabs.value.find((tab) => tab.id === activeTabId.value)
  if (activeTab) {
    activeTab.sql = value
    schedulePersistTabs()
  }
  if (!writeMode.value) schedulePrecheck()
  if (dsId.value) requestColumns(value)
})

async function execute() {
  const id = dsId.value
  const text = sql.value
  if (!id || !text.trim()) return
  const tool = writeMode.value ? `${id}_execute_statement` : `${id}_execute_query`
  const args = writeMode.value ? { sql: text, confirm: true } : { sql: text }
  running.value = true
  error.value = ''
  try {
    result.value = (await mcpApi.callTool(tool, args)) as ToolCallResult
    recordSqlHistory(historyScope.value, id, { sql: text, tool, ok: true })
  } catch (e) {
    error.value = errorMessage(e)
    recordSqlHistory(historyScope.value, id, { sql: text, tool, ok: false })
  } finally {
    running.value = false
    refreshHistory()
  }
}

async function onCopy() {
  try {
    await navigator.clipboard.writeText(pretty.value)
    copied.value = true
    if (copiedTimer) clearTimeout(copiedTimer)
    copiedTimer = setTimeout(() => (copied.value = false), 1500)
  } catch {
    /* clipboard unavailable */
  }
}

onMounted(loadSources)
onBeforeUnmount(() => {
  if (precheckTimer) clearTimeout(precheckTimer)
  if (copiedTimer) clearTimeout(copiedTimer)
  if (saveTabsTimer) clearTimeout(saveTabsTimer)
  persistTabs()
})
</script>

<style scoped>
.ds-bar {
  margin-bottom: 12px;
}

.actions {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-top: 12px;
}

.sql-tabs {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  margin-bottom: 8px;
}

.sql-tab {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 2px 8px;
  border: 1px solid var(--app-border, rgb(0 0 0 / 10%));
  border-radius: 6px;
  cursor: pointer;
  font-size: 12px;
}

.sql-tab.active {
  border-color: var(--app-primary, #1677ff);
  color: var(--app-primary, #1677ff);
}

.sql-tab-title {
  max-width: 140px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.sql-tab-close {
  color: var(--app-text-tertiary, rgb(0 0 0 / 45%));
}

.meta {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 8px;
  color: var(--app-text-secondary);
}

.null {
  color: var(--app-text-tertiary, rgb(0 0 0 / 45%));
}

.result {
  max-height: 360px;
  overflow: auto;
  background: var(--app-fill, rgb(0 0 0 / 4%));
  border-radius: 6px;
  padding: 8px;
}

.error-box {
  margin-top: 12px;
}

.history-row {
  display: flex;
  align-items: center;
  gap: 12px;
  width: 100%;
}

.history-sql {
  flex: 1;
  margin: 0;
  white-space: pre-wrap;
  word-break: break-all;
  font-size: 12px;
}
</style>
