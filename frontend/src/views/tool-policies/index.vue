<template>
  <AppListPage
    :title="$t('toolPolicy.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="name"
    size="small"
    :empty-text="$t('toolPolicy.noRows')"
    @retry="reload"
  >
    <template #filters>
      <a-form layout="inline">
        <a-form-item :label="$t('toolPolicy.datasource')">
          <a-select
            v-model:value="datasourceId"
            style="width: 260px"
            :placeholder="$t('toolPolicy.pickDatasource')"
            :loading="loadingSources"
            data-testid="policy-datasource"
            @change="loadPolicies"
          >
            <a-select-option v-for="ds in sources" :key="ds.id" :value="ds.id">
              {{ ds.name }} ({{ ds.id }})
            </a-select-option>
          </a-select>
        </a-form-item>
        <a-form-item>
          <a-button :disabled="!datasourceId" :loading="loading" @click="loadPolicies">
            {{ $t('common.refresh') }}
          </a-button>
        </a-form-item>
      </a-form>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon>
        <template #message>
          <div>{{ $t('toolPolicy.hint') }}</div>
          <div>{{ $t('toolPolicy.dailyQuotaHint') }}</div>
          <div>{{ $t('toolPolicy.writeToolHint') }}</div>
        </template>
      </a-alert>
    </template>

    <a-table-column key="tool" :title="$t('toolPolicy.tool')" data-index="tool" :sorter="byString('tool')">
      <template #default="{ record }">
        <span>{{ record.tool }}</span>
        <a-tag v-if="record.tool === WRITE_TOOL" color="red" style="margin-left: 6px">
          {{ $t('mcp.writeToolBadge') }}
        </a-tag>
      </template>
    </a-table-column>
    <a-table-column key="enabled" :title="$t('toolPolicy.enabled')" :width="90">
      <template #default="{ record }">
        <a-switch v-model:checked="record.enabled" />
      </template>
    </a-table-column>
    <a-table-column
      key="max_rows"
      :title="$t('toolPolicy.maxRows')"
      :width="130"
      :sorter="byNumber('max_rows')"
    >
      <template #default="{ record }">
        <a-input-number
          v-model:value="record.max_rows"
          :min="1"
          :placeholder="$t('toolPolicy.inherit')"
          style="width: 100%"
        />
      </template>
    </a-table-column>
    <a-table-column key="max_bytes" :title="$t('toolPolicy.maxBytes')" :width="140">
      <template #default="{ record }">
        <a-input-number
          v-model:value="record.max_bytes"
          :min="1"
          :placeholder="$t('toolPolicy.inherit')"
          style="width: 100%"
        />
      </template>
    </a-table-column>
    <a-table-column key="timeout_secs" :title="$t('toolPolicy.timeout')" :width="130">
      <template #default="{ record }">
        <a-input-number
          v-model:value="record.timeout_secs"
          :min="1"
          :placeholder="$t('toolPolicy.inherit')"
          style="width: 100%"
        />
      </template>
    </a-table-column>
    <a-table-column key="qps" :title="$t('toolPolicy.qps')" :width="110">
      <template #default="{ record }">
        <a-input-number
          v-model:value="record.qps"
          :min="1"
          :placeholder="$t('toolPolicy.inherit')"
          style="width: 100%"
        />
      </template>
    </a-table-column>
    <a-table-column
      key="daily_quota"
      :title="$t('toolPolicy.dailyQuota')"
      :width="140"
      :sorter="byNumber('daily_quota')"
    >
      <template #default="{ record }">
        <a-input-number
          v-model:value="record.daily_quota"
          :min="0"
          :precision="0"
          :placeholder="$t('toolPolicy.inherit')"
          :data-testid="`policy-daily-quota-${record.tool}`"
          style="width: 100%"
        />
      </template>
    </a-table-column>
    <a-table-column key="confirm_required" :title="$t('toolPolicy.confirm')" :width="110">
      <template #default="{ record }">
        <a-switch v-model:checked="record.confirm_required" />
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="180">
      <template #default="{ record }">
        <a-button
          size="small"
          type="primary"
          :disabled="!isDirty(record)"
          :loading="saving[record.name]"
          :data-testid="`policy-save-${record.tool}`"
          @click="save(record)"
        >
          {{ $t('common.save') }}
        </a-button>
        <a-popconfirm
          :title="$t('toolPolicy.resetConfirm', { tool: record.tool })"
          :ok-text="$t('common.confirm')"
          :cancel-text="$t('common.cancel')"
          @confirm="resetRow(record)"
        >
          <a-button size="small" class="reset" :disabled="isDefault(record)" :loading="saving[record.name]">
            {{ $t('toolPolicy.reset') }}
          </a-button>
        </a-popconfirm>
      </template>
    </a-table-column>
  </AppListPage>
</template>

<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import AppListPage from '@/components/AppListPage.vue'
import * as datasourceApi from '@/api/datasource'
import * as mcpApi from '@/api/mcp'
import { errorMessage } from '@/utils/errorMessage'
import type { DataSource } from '@/types/datasource'
import type { ToolPolicy, ToolPolicyPayload } from '@/types/mcp'
import { byNumber, byString } from '@/composables/useTableQuery'
import { DATA_SOURCE_TOOLS, WRITE_TOOL, qualifiedToolName } from '@/utils/mcpTools'

/** 一行的可编辑状态（限额 `null` = 继承全局默认）。 */
interface PolicyRow {
  name: string
  tool: string
  enabled: boolean
  max_rows: number | null
  max_bytes: number | null
  timeout_secs: number | null
  qps: number | null
  /** 每工具日调用配额；null = 不限额（interfaces.md §10.2）。 */
  daily_quota: number | null
  confirm_required: boolean
}

const { t } = useI18n()

// 每个数据源固定 7 个工具（6 个只读 + 特权写），行数有界，无需分页。
const sources = ref<DataSource[]>([])
const loadingSources = ref(false)
const datasourceId = ref<string | undefined>()
const rows = ref<PolicyRow[]>([])
const loading = ref(false)
const error = ref('')
const saving = reactive<Record<string, boolean>>({})
/** 服务端已知值，用于判断某行是否被改动。 */
const baseline = reactive<Record<string, string>>({})

function toRow(policy: ToolPolicy): PolicyRow {
  return {
    name: policy.name,
    tool: policy.tool,
    enabled: policy.enabled,
    max_rows: policy.max_rows ?? null,
    max_bytes: policy.max_bytes ?? null,
    timeout_secs: policy.timeout_secs ?? null,
    qps: policy.qps ?? null,
    daily_quota: policy.daily_quota ?? null,
    confirm_required: policy.confirm_required,
  }
}

function snapshot(row: PolicyRow): string {
  return JSON.stringify([
    row.enabled,
    row.max_rows ?? null,
    row.max_bytes ?? null,
    row.timeout_secs ?? null,
    row.qps ?? null,
    row.daily_quota ?? null,
    row.confirm_required,
  ])
}

function isDirty(row: PolicyRow): boolean {
  return baseline[row.name] !== snapshot(row)
}

function isDefault(row: PolicyRow): boolean {
  return (
    row.enabled &&
    !row.confirm_required &&
    row.max_rows == null &&
    row.max_bytes == null &&
    row.timeout_secs == null &&
    row.qps == null &&
    row.daily_quota == null
  )
}

/** 正数才提交；空/0 → `null`（后端会拒绝显式的 0）。 */
function positive(value: number | null): number | null {
  return typeof value === 'number' && value > 0 ? value : null
}

function toPayload(row: PolicyRow): ToolPolicyPayload {
  return {
    enabled: row.enabled,
    max_rows: positive(row.max_rows),
    max_bytes: positive(row.max_bytes),
    timeout_secs: positive(row.timeout_secs),
    qps: positive(row.qps),
    daily_quota: positive(row.daily_quota),
    confirm_required: row.confirm_required,
  }
}

function defaultPayload(): ToolPolicyPayload {
  return {
    enabled: true,
    max_rows: null,
    max_bytes: null,
    timeout_secs: null,
    qps: null,
    daily_quota: null,
    confirm_required: false,
  }
}

async function loadSources() {
  loadingSources.value = true
  try {
    const page = await datasourceApi.list({ page: 1, page_size: 100 })
    sources.value = page.items
    if (!datasourceId.value && sources.value.length) {
      datasourceId.value = sources.value[0].id
    }
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loadingSources.value = false
  }
}

/**
 * 每次加载自增；只有最后一次的结果可以落表。挂载时的首轮加载与用户切换数据源
 * 触发的加载会并行，旧请求回来晚一步就会把新选的数据源行覆盖掉（表格重渲染 ⇒
 * 正在编辑的输入被重置、保存按钮变灰）。
 */
let loadSeq = 0

async function loadPolicies() {
  if (!datasourceId.value) {
    rows.value = []
    return
  }
  const seq = ++loadSeq
  loading.value = true
  error.value = ''
  try {
    // The list endpoint hides disabled tools, so the names are derived from the
    // data source id instead — otherwise a disabled tool could never be shown
    // (nor re-enabled) here. The privileged write tool is always included: it
    // stays hidden until a policy row exists (§20.1 #2), so this page is the
    // only place it can be enabled.
    const id = datasourceId.value
    const policies = await Promise.all(
      DATA_SOURCE_TOOLS.map((base) => mcpApi.getToolPolicy(qualifiedToolName(id, base))),
    )
    if (seq !== loadSeq) return
    rows.value = policies.map((policy) => {
      const row = toRow(policy)
      baseline[row.name] = snapshot(row)
      return row
    })
  } catch (e) {
    if (seq === loadSeq) error.value = errorMessage(e)
  } finally {
    if (seq === loadSeq) loading.value = false
  }
}

/** 错误态重试：数据源下拉与策略行都重拉。 */
function reload() {
  error.value = ''
  return Promise.all([loadSources(), loadPolicies()])
}

async function put(row: PolicyRow, payload: ToolPolicyPayload) {
  saving[row.name] = true
  try {
    const updated = await mcpApi.updateToolPolicy(row.name, payload)
    Object.assign(row, toRow(updated))
    baseline[row.name] = snapshot(row)
    message.success(t('toolPolicy.saved'))
  } catch {
    // 失败回滚：放弃本地未保存改动，按服务端真值重拉（FE3）
    await loadPolicies()
  } finally {
    saving[row.name] = false
  }
}

/**
 * 日配额显式填 0 是非法值（后端 PUT 会 400，见 interfaces.md §10.1/§10.2），
 * 前端先拦一层并提示；留空才表示「不限额」。其它限额沿用 positive() 的
 * 0/空 → null 语义，不受影响。
 */
function invalidQuota(row: PolicyRow): boolean {
  return row.daily_quota != null && row.daily_quota <= 0
}

function save(row: PolicyRow) {
  if (invalidQuota(row)) {
    message.error(t('toolPolicy.dailyQuotaInvalid'))
    return Promise.resolve()
  }
  return put(row, toPayload(row))
}

function resetRow(row: PolicyRow) {
  return put(row, defaultPayload())
}

onMounted(async () => {
  await loadSources()
  await loadPolicies()
})
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}

.reset {
  margin-left: 8px;
}
</style>
