<template>
  <a-card :title="tool ? tool.name : $t('mcp.invoke')" size="small">
    <template v-if="tool">
      <p v-if="tool.description" class="desc">{{ tool.description }}</p>

      <!-- §20.7 #3：写工具的危险提示与 kind 说明（只读工具的调用面板不变） -->
      <a-alert
        v-if="isWrite"
        class="write-alert"
        type="error"
        show-icon
        data-testid="mcp-write-hint"
        :message="$t('mcp.writeToolAlert')"
      >
        <template #description>{{ $t('mcp.writeToolAdvice') }}</template>
      </a-alert>

      <template v-if="templates.length">
        <div class="template-bar">
          <a-select
            :value="undefined"
            style="width: 240px"
            :placeholder="$t('mcp.template.load')"
            data-testid="template-select"
            @select="onLoadTemplate"
          >
            <a-select-option v-for="tpl in templates" :key="tpl.id" :value="tpl.id">
              {{ tpl.name }}
            </a-select-option>
          </a-select>
        </div>
      </template>

      <a-form layout="vertical">
        <template v-for="(prop, key) in properties" :key="key">
          <a-form-item :label="String(key) + (isRequired(String(key)) ? ' *' : '')">
            <!-- enum → Select -->
            <a-select
              v-if="prop.enum"
              v-model:value="model[String(key)]"
              allow-clear
              :options="enumOptions(prop.enum)"
            />
            <!-- sql → SQL 编辑器（CodeMirror 6）+ 只读守卫预检 -->
            <template v-else-if="isSqlField(String(key))">
              <div v-if="sqlTabs.length" class="sql-tabs" data-testid="sql-tabs">
                <div
                  v-for="tab in sqlTabs"
                  :key="tab.id"
                  class="sql-tab"
                  data-testid="sql-tab-item"
                  :draggable="renamingTabId !== tab.id"
                  :class="{
                    active: tab.id === activeTabId,
                    dragging: tab.id === draggingTabId,
                    'drag-over': tab.id === dragOverTabId,
                  }"
                  @dragstart="onTabDragStart(tab.id, $event)"
                  @dragover="onTabDragOver(tab.id, $event)"
                  @dragenter.prevent
                  @drop="onTabDrop(tab.id, $event)"
                  @dragend="onTabDragEnd"
                >
                  <span class="sql-tab-grip" aria-hidden="true">⋮⋮</span>
                  <a-input
                    v-if="renamingTabId === tab.id"
                    :ref="setRenameInput"
                    v-model:value="renameDraft"
                    size="small"
                    class="sql-tab-rename"
                    data-testid="sql-tab-rename-input"
                    @press-enter="commitSqlTabRename(tab)"
                    @blur="commitSqlTabRename(tab)"
                    @keydown.esc.stop.prevent="cancelSqlTabRename"
                  />
                  <button
                    v-else
                    type="button"
                    class="sql-tab-title"
                    data-testid="sql-tab"
                    :title="$t('mcp.sqlTabRename')"
                    @click="switchSqlTab(tab.id)"
                    @dblclick.stop="startSqlTabRename(tab)"
                  >
                    {{ tab.title }}
                  </button>
                  <a-popconfirm
                    v-if="tab.sql.trim()"
                    :title="$t('mcp.sqlTabCloseConfirm', { name: tab.title })"
                    @confirm="closeSqlTab(tab.id)"
                  >
                    <button
                      type="button"
                      class="sql-tab-close"
                      data-testid="sql-tab-close"
                      :aria-label="$t('mcp.sqlTabClose')"
                    >
                      ×
                    </button>
                  </a-popconfirm>
                  <button
                    v-else
                    type="button"
                    class="sql-tab-close"
                    data-testid="sql-tab-close"
                    :aria-label="$t('mcp.sqlTabClose')"
                    @click="closeSqlTab(tab.id)"
                  >
                    ×
                  </button>
                </div>
                <a-button
                  size="small"
                  type="text"
                  data-testid="sql-tab-add"
                  :disabled="sqlTabs.length >= SQL_TABS_LIMIT"
                  :aria-label="$t('mcp.sqlTabAdd')"
                  @click="addSqlTab"
                >
                  +
                </a-button>
              </div>
              <SqlEditor
                v-model="model[String(key)]"
                :db-type="sqlContext?.dbType ?? 'mysql'"
                :schema="sqlContext?.schema ?? null"
                :default-schema="sqlContext?.defaultSchema ?? null"
                :theme="appStore.themeMode"
                :placeholder="$t('mcp.sqlPlaceholder')"
                :diagnostic="diagnostic"
                @statement="currentStatement = $event"
              />
              <div v-if="sqlContext?.truncated" class="hint" data-testid="sql-autocomplete-truncated">
                {{ $t('mcp.autocompleteTruncated') }}
              </div>
              <div v-if="columnProgress.loading" class="hint" data-testid="sql-column-progress">
                <a-spin size="small" />
                {{ $t('mcp.columnLoading', { n: columnProgress.pending }) }}
              </div>
              <div v-if="!isWrite" class="precheck" data-testid="sql-precheck">
                <a-spin v-if="precheck.loading" size="small" />
                <a-tag v-else-if="precheck.allowed === true" color="green">
                  {{ $t('mcp.precheck.ok') }}
                </a-tag>
                <a-tag v-else-if="precheck.allowed === false" color="red">
                  {{ $t('mcp.precheck.rejected') }}
                </a-tag>
                <span v-if="precheck.reason" class="precheck-reason">{{ precheck.reason }}</span>
              </div>
              <!-- 只读预检只看 SELECT/SHOW/EXPLAIN，对写工具必然「拒绝」，故不显示 -->
              <div v-else class="hint">{{ $t('mcp.writeNoPrecheck') }}</div>
            </template>
            <!-- boolean → Switch -->
            <a-switch v-else-if="prop.type === 'boolean'" v-model:checked="model[String(key)]" />
            <!-- integer/number：有 min&max 用 Slider，否则数字输入 -->
            <a-slider
              v-else-if="isNumber(prop) && prop.minimum != null && prop.maximum != null"
              v-model:value="model[String(key)]"
              :min="prop.minimum"
              :max="prop.maximum"
            />
            <a-input-number
              v-else-if="isNumber(prop)"
              v-model:value="model[String(key)]"
              style="width: 100%"
            />
            <!-- array → 多值输入 -->
            <a-select
              v-else-if="prop.type === 'array'"
              v-model:value="model[String(key)]"
              mode="tags"
              :placeholder="$t('mcp.multiValue')"
            />
            <!-- 日期格式 → DatePicker -->
            <a-date-picker
              v-else-if="prop.format === 'date' || prop.format === 'date-time'"
              v-model:value="model[String(key)]"
              show-time
              value-format="YYYY-MM-DD HH:mm:ss"
              style="width: 100%"
            />
            <!-- 嵌套对象 → 分组 -->
            <div v-else-if="prop.type === 'object'" class="group">
              <a-form-item
                v-for="(sub, subKey) in prop.properties"
                :key="subKey"
                :label="String(subKey)"
                class="group-item"
              >
                <a-input v-model:value="model[String(key)][String(subKey)]" allow-clear />
                <div v-if="sub.description" class="hint">{{ sub.description }}</div>
              </a-form-item>
              <a-empty v-if="!prop.properties" :description="$t('mcp.objectEmpty')" />
            </div>
            <a-input v-else v-model:value="model[String(key)]" allow-clear />
            <div v-if="prop.description" class="hint">{{ prop.description }}</div>
          </a-form-item>
        </template>

        <a-space>
          <a-button
            v-if="hasSql"
            data-testid="mcp-run-current"
            :disabled="!model.sql?.trim()"
            @click="onRunCurrent"
          >
            {{ $t('mcp.runCurrent') }}
          </a-button>
          <a-button type="primary" data-testid="mcp-invoke" :loading="loading" @click="onSubmit">
            {{ $t('mcp.submit') }}
          </a-button>
          <a-button data-testid="template-save" @click="saveOpen = true">
            {{ $t('mcp.template.save') }}
          </a-button>
        </a-space>
      </a-form>

      <a-alert
        v-if="error"
        class="error-box"
        data-testid="mcp-error"
        type="error"
        show-icon
        :message="$t(`mcp.err.${error.kind}.label`)"
      >
        <template #description>
          <div>{{ $t(`mcp.err.${error.kind}.advice`) }}</div>
          <pre v-if="error.message" class="error-detail">{{ error.message }}</pre>
        </template>
      </a-alert>

      <template v-if="result">
        <a-divider>{{ $t('mcp.result') }}</a-divider>
        <div class="meta">
          <a-tag v-if="truncated" color="orange">{{ $t('mcp.truncated') }}</a-tag>
          <span v-if="rowCount != null">{{ $t('mcp.rows') }}: {{ rowCount }}</span>
          <span v-if="durationMs != null">
            {{ $t('mcp.duration') }}: {{ durationMs }} {{ $t('common.ms') }}
          </span>
          <a-button size="small" @click="onCopy">{{ copied ? $t('mcp.copied') : $t('mcp.copy') }}</a-button>
          <a-button v-if="tableColumns.length" size="small" @click="onExportCsv">
            {{ $t('mcp.exportCsv') }}
          </a-button>
        </div>
        <a-table
          v-if="tableColumns.length"
          size="small"
          :columns="tableColumns"
          :data-source="tableData"
          :pagination="false"
          :scroll="{ x: 'max-content' }"
          data-testid="mcp-result-table"
        >
          <template #bodyCell="{ column, record }">
            <span v-if="record[String(column.dataIndex)] === null" class="null">NULL</span>
            <span v-else>{{ record[String(column.dataIndex)] }}</span>
          </template>
        </a-table>
        <pre v-else class="result" data-testid="mcp-result">{{ pretty }}</pre>
      </template>
    </template>
    <a-empty v-else :description="$t('mcp.noTools')" />

    <a-modal
      v-model:open="saveOpen"
      :title="$t('mcp.template.save')"
      :ok-text="$t('common.save')"
      :cancel-text="$t('common.cancel')"
      @ok="onSaveTemplate"
    >
      <a-input v-model:value="templateName" :placeholder="$t('mcp.template.name')" />
    </a-modal>
  </a-card>

  <a-card
    v-if="hasSql"
    :title="$t('mcp.sqlHistory')"
    size="small"
    class="sql-history-card"
    data-testid="sql-history-card"
  >
    <template #extra>
      <a-button v-if="sqlHistory.length" size="small" data-testid="sql-history-clear" @click="onClearHistory">
        {{ $t('mcp.sqlHistoryClear') }}
      </a-button>
    </template>
    <a-empty v-if="!sqlHistory.length" :description="$t('mcp.sqlHistoryEmpty')" />
    <a-list v-else size="small" :data-source="sqlHistory" data-testid="sql-history">
      <template #renderItem="{ item }">
        <a-list-item data-testid="sql-history-item">
          <div class="sql-history-row">
            <div class="sql-history-meta">
              <a-tag :color="item.ok ? 'green' : 'red'">
                {{ item.ok ? $t('mcp.sqlHistoryOk') : $t('mcp.sqlHistoryError') }}
              </a-tag>
              <span class="hint">{{ item.tool }}</span>
              <span class="hint">{{ formatHistoryTime(item.at) }}</span>
              <a-button
                type="link"
                size="small"
                data-testid="sql-history-reuse"
                @click="onReuseHistory(item)"
              >
                {{ $t('mcp.sqlHistoryReuse') }}
              </a-button>
            </div>
            <pre class="sql-history-sql">{{ item.sql }}</pre>
          </div>
        </a-list-item>
      </template>
    </a-list>
  </a-card>
</template>

<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import * as mcpApi from '@/api/mcp'
import { useAppStore } from '@/stores/app'
import { useUserStore } from '@/stores/user'
import { useMcpStore } from '@/stores/mcp'
import { useSqlSchema } from '@/composables/useSqlSchema'
import { datasourceOf, isWriteTool } from '@/utils/mcpTools'
import { classifyMcpError, type ClassifiedMcpError } from '@/utils/mcpErrors'
import { listTemplates, saveTemplate, type ToolTemplate } from '@/utils/toolTemplates'
import { clearSqlHistory, listSqlHistory, recordSqlHistory, type SqlHistoryEntry } from '@/utils/sqlHistory'
import { formatDateTime } from '@/utils/date'
import {
  SQL_TABS_LIMIT,
  loadSqlTabs,
  moveSqlTab,
  newSqlTab,
  normalizeSqlTabTitle,
  saveSqlTabs,
  type SqlTab,
} from '@/utils/sqlTabs'
import type { JsonSchemaProperty, McpTool, ToolCallResult } from '@/types/mcp'

const SqlEditor = defineAsyncComponent(() => import('@/components/SqlEditor/index.vue'))

const props = defineProps<{
  tool: McpTool | null
  /** 回放 / 复现时预填的参数（父组件保证与 `tool` 匹配）。 */
  prefill?: Record<string, unknown> | null
}>()
const emit = defineEmits<{ (e: 'called'): void }>()

const { t } = useI18n()
const store = useMcpStore()
const appStore = useAppStore()
const userStore = useUserStore()
const {
  context: sqlContext,
  progress: columnProgress,
  open: openSqlSchema,
  requestColumns,
  clear: clearSqlSchema,
} = useSqlSchema()
const loading = ref(false)
const result = ref<ToolCallResult | null>(null)
const error = ref<ClassifiedMcpError | null>(null)
const model = reactive<Record<string, any>>({})
const currentStatement = ref<string | null>(null)
const sqlHistory = ref<SqlHistoryEntry[]>([])
const sqlTabs = ref<SqlTab[]>([])
const activeTabId = ref('')
const activeTab = computed(() => sqlTabs.value.find((tab) => tab.id === activeTabId.value) ?? null)
let loadedTabsScope = ''
let loadedTabsUser: { tenantId?: string; username?: string } = {}
let tabsSaveTimer: ReturnType<typeof setTimeout> | undefined
const renamingTabId = ref('')
const renameDraft = ref('')
const renameInput = ref<{ focus?: () => void; select?: () => void } | null>(null)
function setRenameInput(el: unknown) {
  renameInput.value = (el as { focus?: () => void; select?: () => void } | null) ?? null
}
const draggingTabId = ref('')
const dragOverTabId = ref('')
const hasSql = computed(() => Boolean(props.tool?.input_schema?.properties?.sql))
const historyDatasourceId = computed(() => (props.tool ? datasourceOf(props.tool.name) : undefined))
const historyScope = computed(() => ({
  tenantId: userStore.userInfo?.tenant_id,
  username: userStore.userInfo?.username,
}))
const diagnostic = computed(() =>
  precheck.allowed === false ? precheck.reason || t('mcp.precheck.rejected') : null,
)

const copied = ref(false)
const saveOpen = ref(false)
const templateName = ref('')
const templates = ref<ToolTemplate[]>([])

const precheck = reactive<{ loading: boolean; allowed: boolean | null; reason: string }>({
  loading: false,
  allowed: null,
  reason: '',
})
let precheckTimer: ReturnType<typeof setTimeout> | undefined
let columnTimer: ReturnType<typeof setTimeout> | undefined

/** 特权写工具（§20.1）：跳过只读预检，并给出高危提示。 */
const isWrite = computed(() => (props.tool ? isWriteTool(props.tool.name) : false))

const properties = computed<Record<string, JsonSchemaProperty>>(
  () => props.tool?.input_schema?.properties ?? {},
)

const pretty = computed(() => (result.value ? JSON.stringify(payload.value, null, 2) : ''))

const payload = computed<unknown>(() => {
  const raw = result.value as Record<string, unknown> | null
  if (!raw) return null
  let value: unknown = raw.content ?? raw
  if (typeof value === 'string') {
    try {
      value = JSON.parse(value)
    } catch {
      /* 保持原字符串 */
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

const rowCount = computed(() => (rows.value.length ? rows.value.length : undefined))
const truncated = computed(() => Boolean((payload.value as Record<string, unknown>)?.truncated))
const durationMs = computed(() => result.value?.duration_ms as number | undefined)

function isNumber(prop: JsonSchemaProperty): boolean {
  return prop.type === 'integer' || prop.type === 'number'
}

function isSqlField(key: string): boolean {
  return key === 'sql'
}

function enumOptions(values: unknown[]): { label: string; value: string | number }[] {
  return values
    .filter((v): v is string | number => typeof v === 'string' || typeof v === 'number')
    .map((v) => ({ label: String(v), value: v }))
}

function isRequired(key: string): boolean {
  return props.tool?.input_schema?.required?.includes(key) ?? false
}

watch(
  () => props.tool,
  (tool) => {
    flushSqlTabs()
    result.value = null
    error.value = null
    currentStatement.value = null
    resetPrecheck()
    if (columnTimer) clearTimeout(columnTimer)
    for (const k of Object.keys(model)) delete model[k]
    if (tool?.input_schema?.properties) {
      for (const [k, v] of Object.entries(tool.input_schema.properties)) {
        if (v.default !== undefined) model[k] = v.default
        else if (v.type === 'object') model[k] = {}
      }
    }
    loadTabsForTool(tool)
    if (tool?.input_schema?.properties?.sql) model.sql = activeTab.value?.sql ?? ''
    if (tool && props.prefill) Object.assign(model, props.prefill)
    templates.value = listTemplates().filter((tpl) => tpl.tool === tool?.name)
    refreshSqlHistory()
    void refreshSqlContext()
  },
  { immediate: true },
)

function flushSqlTabs() {
  if (tabsSaveTimer) {
    clearTimeout(tabsSaveTimer)
    tabsSaveTimer = undefined
  }
  if (!loadedTabsScope) return
  saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
}

function scheduleSaveTabs() {
  if (tabsSaveTimer) clearTimeout(tabsSaveTimer)
  tabsSaveTimer = setTimeout(flushSqlTabs, 300)
}

function loadTabsForTool(tool: McpTool | null) {
  flushSqlTabs()
  const scopeId = tool && tool.input_schema?.properties?.sql ? (datasourceOf(tool.name) ?? tool.name) : ''
  loadedTabsScope = scopeId
  loadedTabsUser = { ...historyScope.value }
  if (!scopeId) {
    sqlTabs.value = []
    activeTabId.value = ''
    return
  }
  const snapshot = loadSqlTabs(loadedTabsUser, scopeId)
  sqlTabs.value = snapshot.tabs
  activeTabId.value = snapshot.activeId
  saveSqlTabs(loadedTabsUser, scopeId, snapshot.tabs, snapshot.activeId)
}

function startSqlTabRename(tab: SqlTab) {
  renamingTabId.value = tab.id
  renameDraft.value = tab.title
  void nextTick(() => {
    renameInput.value?.focus?.()
    renameInput.value?.select?.()
  })
}

function commitSqlTabRename(tab: SqlTab) {
  if (renamingTabId.value !== tab.id) return
  const title = normalizeSqlTabTitle(renameDraft.value, tab.title)
  if (title !== tab.title) {
    tab.title = title
    tab.updatedAt = Date.now()
    saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
  }
  renamingTabId.value = ''
  renameDraft.value = ''
}

function cancelSqlTabRename() {
  renamingTabId.value = ''
  renameDraft.value = ''
}

function onTabDragStart(id: string, event: DragEvent) {
  if (renamingTabId.value === id) {
    event.preventDefault()
    return
  }
  draggingTabId.value = id
  dragOverTabId.value = ''
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', id)
  }
}

function onTabDragOver(id: string, event: DragEvent) {
  if (!draggingTabId.value || draggingTabId.value === id) return
  event.preventDefault()
  dragOverTabId.value = id
}

function onTabDrop(id: string, event: DragEvent) {
  event.preventDefault()
  const source = draggingTabId.value || event.dataTransfer?.getData('text/plain') || ''
  if (source && source !== id) {
    const next = moveSqlTab(sqlTabs.value, source, id)
    if (next !== sqlTabs.value) {
      sqlTabs.value = next
      saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
    }
  }
  draggingTabId.value = ''
  dragOverTabId.value = ''
}

function onTabDragEnd() {
  draggingTabId.value = ''
  dragOverTabId.value = ''
}

function switchSqlTab(id: string) {
  if (id === activeTabId.value) return
  const tab = sqlTabs.value.find((item) => item.id === id)
  if (!tab) return
  flushSqlTabs()
  activeTabId.value = id
  model.sql = tab.sql
  saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
}

function addSqlTab() {
  if (sqlTabs.value.length >= SQL_TABS_LIMIT) {
    message.warning(t('mcp.sqlTabLimit', { n: SQL_TABS_LIMIT }))
    return
  }
  flushSqlTabs()
  const tab = newSqlTab(sqlTabs.value)
  sqlTabs.value = [...sqlTabs.value, tab]
  activeTabId.value = tab.id
  model.sql = ''
  saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
}

function closeSqlTab(id: string) {
  const index = sqlTabs.value.findIndex((tab) => tab.id === id)
  if (index < 0) return
  flushSqlTabs()
  const remaining = sqlTabs.value.filter((tab) => tab.id !== id)
  if (remaining.length === 0) {
    const tab = newSqlTab([])
    sqlTabs.value = [tab]
    activeTabId.value = tab.id
    model.sql = ''
  } else {
    sqlTabs.value = remaining
    if (activeTabId.value === id) {
      const next = remaining[Math.min(index, remaining.length - 1)]
      activeTabId.value = next.id
      model.sql = next.sql
    }
  }
  saveSqlTabs(loadedTabsUser, loadedTabsScope, sqlTabs.value, activeTabId.value)
}

/** 当前数据源的 SQL 执行历史（本地、按用户隔离）。 */
function refreshSqlHistory() {
  const datasourceId = historyDatasourceId.value
  sqlHistory.value = datasourceId && hasSql.value ? listSqlHistory(historyScope.value, datasourceId) : []
}

function formatHistoryTime(at: number): string {
  return formatDateTime(new Date(at).toISOString())
}

function onReuseHistory(entry: SqlHistoryEntry) {
  result.value = null
  error.value = null
  resetPrecheck()
  model.sql = entry.sql
}

function onClearHistory() {
  const datasourceId = historyDatasourceId.value
  if (!datasourceId) return
  clearSqlHistory(historyScope.value, datasourceId)
  sqlHistory.value = []
}

/** 加载当前数据源的方言 + 表名；列信息在 SQL 变化时按需拉取。 */
async function refreshSqlContext() {
  clearSqlSchema()
  const datasourceId = props.tool ? datasourceOf(props.tool.name) : undefined
  if (!datasourceId || !hasSql.value) return
  await openSqlSchema(datasourceId).catch(() => null)
}

// 列补全按需：只在 FROM/JOIN 引用变化后拉取，去抖 500ms。
watch(
  () => model.sql,
  (sql: unknown) => {
    if (columnTimer) clearTimeout(columnTimer)
    if (typeof sql !== 'string' || !sql.trim() || !hasSql.value) return
    columnTimer = setTimeout(() => requestColumns(sql), 500)
  },
)

// 编辑内容同步到当前草稿（本地持久化去抖 300ms）。
watch(
  () => model.sql,
  (value: unknown) => {
    if (typeof value !== 'string') return
    const tab = activeTab.value
    if (!tab || tab.sql === value) return
    tab.sql = value
    tab.updatedAt = Date.now()
    scheduleSaveTabs()
  },
)

// SQL 预检：输入去抖 400ms 后调用后端只读守卫（§15.1），仅判定不执行。
watch(
  () => model.sql,
  (sql: unknown) => {
    if (typeof sql !== 'string') return
    if (precheckTimer) clearTimeout(precheckTimer)
    resetPrecheck()
    if (isWrite.value) return
    const dsId = props.tool ? datasourceOf(props.tool.name) : undefined
    if (!dsId || !sql.trim()) return
    precheckTimer = setTimeout(() => runPrecheck(dsId, sql), 400)
  },
)

function resetPrecheck() {
  precheck.loading = false
  precheck.allowed = null
  precheck.reason = ''
}

async function runPrecheck(dsId: string, sql: string) {
  precheck.loading = true
  try {
    const res = await mcpApi.sqlPrecheck(dsId, sql)
    precheck.allowed = res.allowed
    precheck.reason = res.reason ?? ''
  } catch (e) {
    precheck.allowed = false
    precheck.reason = classifyMcpError(e).message
  } finally {
    precheck.loading = false
  }
}

/** 执行编辑器里选中的语句（无选中则执行光标所在语句）。 */
async function onRunCurrent() {
  const statement = currentStatement.value
  if (!statement) {
    message.warning(t('mcp.runCurrentEmpty'))
    return
  }
  model.sql = statement
  await onSubmit()
}

async function onSubmit() {
  if (!props.tool) return
  loading.value = true
  error.value = null
  const sqlForHistory = hasSql.value && typeof model.sql === 'string' ? model.sql : ''
  const datasourceId = historyDatasourceId.value
  try {
    const args: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(model)) {
      if (v !== undefined && v !== null && v !== '') args[k] = v
    }
    result.value = await store.callTool(props.tool.name, args)
    if (datasourceId && sqlForHistory.trim()) {
      recordSqlHistory(historyScope.value, datasourceId, {
        sql: sqlForHistory,
        tool: props.tool.name,
        ok: true,
      })
      refreshSqlHistory()
    }
    emit('called')
  } catch (e) {
    error.value = classifyMcpError(e)
    if (datasourceId && sqlForHistory.trim()) {
      recordSqlHistory(historyScope.value, datasourceId, {
        sql: sqlForHistory,
        tool: props.tool.name,
        ok: false,
      })
      refreshSqlHistory()
    }
  } finally {
    loading.value = false
  }
}

function onLoadTemplate(value: unknown) {
  const id = String(value)
  const tpl = templates.value.find((x) => x.id === id)
  if (!tpl) return
  for (const k of Object.keys(model)) delete model[k]
  Object.assign(model, tpl.args)
}

function onSaveTemplate() {
  if (!props.tool || !templateName.value.trim()) {
    message.warning(t('mcp.template.nameRequired'))
    return
  }
  const args: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(model)) {
    if (v !== undefined && v !== null && v !== '') args[k] = v
  }
  saveTemplate({ name: templateName.value.trim(), tool: props.tool.name, args })
  templates.value = listTemplates().filter((tpl) => tpl.tool === props.tool?.name)
  templateName.value = ''
  saveOpen.value = false
  message.success(t('mcp.template.saved'))
}

async function onCopy() {
  try {
    await navigator.clipboard.writeText(pretty.value)
    copied.value = true
    setTimeout(() => (copied.value = false), 1500)
  } catch {
    message.error(t('mcp.copyFailed'))
  }
}

function onExportCsv() {
  const header = colNames.value.map(csvCell).join(',')
  const body = rows.value
    .map((r) =>
      colNames.value
        .map((_, i) => csvCell(Array.isArray(r) ? r[i] : (r as Record<string, unknown>)?.[colNames.value[i]]))
        .join(','),
    )
    .join('\n')
  const blob = new Blob([`${header}\n${body}`], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = `${props.tool?.name ?? 'mcp'}.csv`
  a.click()
  URL.revokeObjectURL(url)
}

function csvCell(value: unknown): string {
  if (value == null) return ''
  const s = String(value)
  return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s
}
onBeforeUnmount(flushSqlTabs)
</script>

<style scoped>
.desc {
  color: var(--app-text-secondary);
}

.write-alert {
  margin-bottom: 12px;
}

.hint {
  font-size: 12px;
  color: var(--app-text-tertiary);
}

.sql-tabs {
  display: flex;
  align-items: center;
  gap: 4px;
  margin-bottom: 6px;
  overflow-x: auto;
}

.sql-tab {
  display: inline-flex;
  align-items: center;
  flex: 0 0 auto;
  border: 1px solid var(--app-border);
  border-radius: 6px;
  background: var(--app-fill);
}

.sql-tab.dragging {
  opacity: 0.45;
}

.sql-tab.drag-over {
  outline: 2px dashed var(--app-focus-ring);
}

.sql-tab-grip {
  padding-left: 4px;
  color: var(--app-text-quaternary);
  font-size: 10px;
  cursor: grab;
  user-select: none;
}

.sql-tab-rename {
  width: 120px;
}

.sql-tab.active {
  border-color: var(--app-focus-ring);
  background: var(--app-bg-container);
}

.sql-tab-title {
  padding: 2px 8px;
  border: 0;
  background: transparent;
  color: var(--app-text-secondary);
  font-size: 12px;
  cursor: pointer;
}

.sql-tab.active .sql-tab-title {
  color: var(--app-text-strong);
  font-weight: 600;
}

.sql-tab-close {
  padding: 2px 5px;
  border: 0;
  background: transparent;
  color: var(--app-text-tertiary);
  font-size: 13px;
  cursor: pointer;
}

.sql-tab-close:hover {
  color: var(--app-error);
}

.sql-history-card {
  margin-top: 16px;
}

.sql-history-row {
  display: flex;
  flex-direction: column;
  gap: 6px;
  width: 100%;
}

.sql-history-meta {
  display: flex;
  align-items: center;
  gap: 8px;
}

.sql-history-sql {
  margin: 0;
  max-height: 120px;
  overflow: auto;
  padding: 8px;
  border-radius: 4px;
  background: var(--app-fill);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.template-bar {
  margin-bottom: 12px;
}

.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
}

.precheck {
  display: flex;
  gap: 8px;
  align-items: center;
  margin-top: 4px;
  min-height: 24px;
}

.precheck-reason {
  font-size: 12px;
  color: var(--app-error);
}

.meta {
  display: flex;
  gap: 12px;
  align-items: center;
  margin-bottom: 8px;
}

.result {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 12px;
  max-height: 320px;
  overflow: auto;
  font-size: 12px;
}

.error-box {
  margin-top: 16px;
}

.error-detail {
  margin: 4px 0 0;
  font-size: 12px;
  white-space: pre-wrap;
}

.null {
  color: var(--app-text-quaternary);
  font-style: italic;
}

.group {
  border: 1px solid var(--app-border);
  border-radius: 4px;
  padding: 8px 12px 0;
}

.group-item {
  margin-bottom: 8px;
}
</style>
