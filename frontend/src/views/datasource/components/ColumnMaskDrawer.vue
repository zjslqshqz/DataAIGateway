<template>
  <a-drawer
    :open="open"
    :title="$t('masks.title', { name: sourceName })"
    width="520"
    @close="emit('update:open', false)"
  >
    <a-space direction="vertical" style="width: 100%" :size="12">
      <a-alert type="info" show-icon :message="$t('masks.hint')" />
      <a-button data-testid="mask-suggest" :loading="suggestLoading" @click="openSuggestions">
        {{ $t('masks.suggest') }}
      </a-button>

      <a-collapse v-model:active-key="scopeActive" ghost class="scope-collapse">
        <a-collapse-panel key="scope" :header="$t('masks.scope')">
          <a-space direction="vertical" style="width: 100%" :size="8">
            <a-select
              v-model:value="scopeSchemas"
              mode="multiple"
              allow-clear
              :options="schemaOptions"
              style="width: 100%"
              :placeholder="$t('masks.scopeSchemas')"
              data-testid="mask-scope-schemas"
            />
            <a-select
              v-model:value="scopeTables"
              mode="multiple"
              allow-clear
              :options="tableOptions"
              style="width: 100%"
              :placeholder="$t('masks.scopeTables')"
              data-testid="mask-scope-tables"
            />
            <span class="more">{{ $t('masks.scopeHint') }}</span>
          </a-space>
        </a-collapse-panel>
      </a-collapse>

      <div class="binding-row">
        <span class="binding-label">{{ $t('masks.policy') }}</span>
        <a-select
          v-model:value="policyId"
          style="width: 280px"
          allow-clear
          :loading="policyLoading"
          :placeholder="$t('masks.policyNone')"
          :options="policyOptions"
          data-testid="mask-policy-select"
          @change="onBind"
        />
      </div>
      <template v-if="policyRules.length">
        <a-alert type="success" show-icon :message="$t('masks.policyInherited', { name: policyName })" />
        <div class="policy-rules">
          <a-tag v-for="rule in policyRules" :key="rule.column">
            {{ rule.column }} · {{ $t(`masks.strategies.${rule.strategy}`) }}
          </a-tag>
        </div>
      </template>

      <a-table
        :data-source="rows"
        row-key="column"
        size="small"
        :pagination="false"
        data-testid="mask-table"
        :locale="{ emptyText: $t('masks.empty') }"
      >
        <a-table-column key="column" :title="$t('masks.column')" data-index="column" />
        <a-table-column key="strategy" :title="$t('masks.strategy')">
          <template #default="{ record }">
            <a-select v-model:value="record.strategy" size="small" style="width: 150px">
              <a-select-option v-for="item in STRATEGIES" :key="item" :value="item">
                {{ $t(`masks.strategies.${item}`) }}
              </a-select-option>
            </a-select>
          </template>
        </a-table-column>
        <a-table-column key="source" :width="110">
          <template #default="{ record }">
            <a-tag v-if="policyColumns.has(record.column)" color="orange">
              {{ $t('masks.override') }}
            </a-tag>
          </template>
        </a-table-column>
        <a-table-column key="actions" :width="130">
          <template #default="{ record, index }">
            <a data-testid="mask-preview" @click="openPreview(record)">{{ $t('masks.preview') }}</a>
            <a-divider type="vertical" />
            <a class="danger" data-testid="mask-remove" @click="rows.splice(index, 1)">
              {{ $t('common.delete') }}
            </a>
          </template>
        </a-table-column>
      </a-table>

      <a-space>
        <a-input
          v-model:value="draft"
          data-testid="mask-column"
          style="width: 240px"
          :placeholder="$t('masks.columnPlaceholder')"
          @press-enter="add"
        />
        <a-button data-testid="mask-add" @click="add">{{ $t('masks.add') }}</a-button>
      </a-space>

      <a-button type="primary" data-testid="mask-save" :loading="saving" @click="save">
        {{ $t('common.save') }}
      </a-button>
    </a-space>
  </a-drawer>

  <a-modal
    v-model:open="previewOpen"
    :title="$t('masks.previewTitle', { column: previewRow?.column ?? '' })"
    :footer="null"
    width="460"
  >
    <a-space direction="vertical" style="width: 100%" :size="12">
      <a-alert type="info" show-icon :message="$t('masks.previewHint')" />
      <a-input
        v-model:value="previewValue"
        data-testid="mask-preview-input"
        :placeholder="$t('masks.previewPlaceholder')"
        @press-enter="runPreview"
      />
      <a-button type="primary" data-testid="mask-preview-run" :loading="previewing" @click="runPreview">
        {{ $t('masks.previewRun') }}
      </a-button>
      <p v-if="previewDone" class="preview-result">
        <span class="preview-label">{{ $t('masks.previewResult') }}：</span>
        <code data-testid="mask-preview-result">{{
          previewResult === null ? $t('masks.previewNull') : previewResult
        }}</code>
      </p>
    </a-space>
  </a-modal>

  <a-modal
    v-model:open="suggestOpen"
    :title="$t('masks.suggestTitle', { name: sourceName })"
    :footer="null"
    width="880"
  >
    <a-space direction="vertical" style="width: 100%" :size="12">
      <a-alert type="info" show-icon :message="$t('masks.suggestHint')" />
      <a-alert
        v-if="suggestAiError"
        type="warning"
        show-icon
        :message="$t('masks.suggestAiError', { code: suggestAiError })"
      />
      <!-- Issue #359: fixed width/height — the body scrolls inside the modal
           instead of growing with the suggestion count. -->
      <a-table
        :data-source="sortedSuggestions"
        row-key="column"
        size="small"
        :pagination="false"
        :scroll="{ x: 820, y: 360 }"
        data-testid="mask-suggestion-table"
        :locale="{ emptyText: $t('masks.suggestEmpty') }"
      >
        <a-table-column key="select" :width="44">
          <template #default="{ record }">
            <a-checkbox
              :checked="selectedSuggestionKeys.includes(record.column)"
              :data-testid="`mask-suggest-check-${record.column}`"
              @change="toggleSuggestion(record.column)"
            />
          </template>
        </a-table-column>
        <a-table-column key="column" :title="$t('masks.column')" data-index="column" />
        <a-table-column key="occurrences" :title="$t('masks.suggestOccurrences')">
          <template #default="{ record }">
            <a-tag v-for="item in record.occurrences.slice(0, 3)" :key="`${item.schema}.${item.table}`">
              {{ item.schema }}.{{ item.table }}
            </a-tag>
            <span v-if="record.occurrences.length > 3" class="more">
              +{{ record.occurrences.length - 3 }}
            </span>
          </template>
        </a-table-column>
        <a-table-column key="suggested" :title="$t('masks.strategy')" :width="130">
          <template #default="{ record }">
            <a-select
              v-model:value="strategyDraft[record.column]"
              size="small"
              style="width: 110px"
              :data-testid="`mask-suggest-strategy-${record.column}`"
            >
              <a-select-option v-for="item in STRATEGIES" :key="item" :value="item">
                {{ $t(`masks.strategies.${item}`) }}
              </a-select-option>
            </a-select>
          </template>
        </a-table-column>
        <a-table-column key="current" :title="$t('masks.suggestCurrent')" :width="110">
          <template #default="{ record }">
            {{
              record.current_strategy
                ? $t(`masks.strategies.${record.current_strategy}`)
                : $t('masks.suggestNone')
            }}
          </template>
        </a-table-column>
        <a-table-column key="confidence" :title="$t('masks.suggestConfidence')" :width="100">
          <template #default="{ record }">
            <a-tag :color="record.confidence === 'high' ? 'red' : 'orange'">
              {{ $t(`masks.suggestConfidenceLevels.${record.confidence}`) }}
            </a-tag>
          </template>
        </a-table-column>
        <a-table-column key="reason" :title="$t('masks.suggestReason')">
          <template #default="{ record }">
            <span>{{ record.reason }}</span>
            <a-tag v-if="record.conflict" color="red" class="conflict">
              {{ $t('masks.suggestConflict') }}
            </a-tag>
          </template>
        </a-table-column>
      </a-table>
      <a-space>
        <a-button
          type="primary"
          data-testid="mask-suggest-apply"
          :loading="applying"
          :disabled="!selectedSuggestionKeys.length"
          @click="applySuggestions"
        >
          {{ $t('masks.suggestApply', { n: selectedSuggestionKeys.length }) }}
        </a-button>
        <a-button
          data-testid="mask-suggest-save-policy"
          :disabled="!selectedSuggestionKeys.length"
          @click="openPolicySave"
        >
          {{ $t('masks.suggestSavePolicy') }}
        </a-button>
        <span class="more">{{ $t('masks.suggestSelectHint') }}</span>
      </a-space>
    </a-space>
  </a-modal>

  <a-modal
    v-model:open="policySaveOpen"
    :title="$t('masks.policySetTitle')"
    :confirm-loading="policySaving"
    :ok-text="$t('common.save')"
    :cancel-text="$t('common.cancel')"
    @ok="saveAsPolicySet"
  >
    <a-space direction="vertical" style="width: 100%" :size="12">
      <a-input
        v-model:value="policyNameDraft"
        data-testid="mask-policy-set-name"
        :placeholder="$t('masks.policySetNamePh')"
        @press-enter="saveAsPolicySet"
      />
      <a-checkbox v-model:checked="bindAfterSave" data-testid="mask-policy-set-bind">
        {{ $t('masks.policySetBind') }}
      </a-checkbox>
    </a-space>
  </a-modal>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import * as maskApi from '@/api/columnMasks'
import * as suggestionApi from '@/api/maskSuggestions'
import * as datasourceApi from '@/api/datasource'
import type { ColumnMask, MaskStrategy } from '@/api/columnMasks'
import type { MaskSuggestion } from '@/api/maskSuggestions'
import {
  createPolicy,
  getBinding,
  getPolicy,
  listPolicies,
  setBinding,
  type MaskRule,
} from '@/api/maskPolicies'
import { errorMessage } from '@/utils/errorMessage'

const props = defineProps<{
  open: boolean
  sourceId: string
  sourceName: string
}>()
const emit = defineEmits<{ (event: 'update:open', value: boolean): void }>()

const { t } = useI18n()
const STRATEGIES: MaskStrategy[] = ['full', 'partial', 'null']
const rows = ref<ColumnMask[]>([])
const draft = ref('')
const saving = ref(false)
const policyId = ref<string | undefined>(undefined)
const policyName = ref('')
const policyRules = ref<MaskRule[]>([])
const policyOptions = ref<{ label: string; value: string }[]>([])
const policyLoading = ref(false)
const policyColumns = computed(() => new Set(policyRules.value.map((rule) => rule.column)))

/** §25.8 试算：纯函数预览，可以预览**尚未保存**的策略。 */
const previewOpen = ref(false)
const previewRow = ref<ColumnMask | null>(null)
const previewValue = ref('')
const previewResult = ref<string | null>(null)
const previewDone = ref(false)
const previewing = ref(false)

const suggestOpen = ref(false)
const suggestLoading = ref(false)
const applying = ref(false)
const suggestions = ref<MaskSuggestion[]>([])
const selectedSuggestionKeys = ref<string[]>([])
// §55 扫描范围：大库可只扫部分 schema/表，显著缩短耗时与超时风险。
const scopeActive = ref<string[]>(['scope'])
const scopeSchemas = ref<string[]>([])
const scopeTables = ref<string[]>([])
const schemaOptions = ref<{ label: string; value: string }[]>([])
const tableOptions = ref<{ label: string; value: string }[]>([])
const strategyDraft = ref<Record<string, MaskStrategy>>({})
const useAi = ref(false)
const suggestAiError = ref('')
const policySaveOpen = ref(false)
const policyNameDraft = ref('')
const bindAfterSave = ref(true)
const policySaving = ref(false)

const CONFIDENCE_RANK: Record<string, number> = { high: 0, medium: 1 }
/** Issue #359: highest confidence first, then column name for a stable order. */
const sortedSuggestions = computed(() =>
  [...suggestions.value].sort((a, b) => {
    const rank = (CONFIDENCE_RANK[a.confidence] ?? 9) - (CONFIDENCE_RANK[b.confidence] ?? 9)
    return rank !== 0 ? rank : a.column.localeCompare(b.column)
  }),
)

function selectedRules(): { column: string; strategy: MaskStrategy }[] {
  return sortedSuggestions.value
    .filter((item) => selectedSuggestionKeys.value.includes(item.column))
    .map((item) => ({
      column: item.column,
      strategy: strategyDraft.value[item.column] ?? item.suggested_strategy,
    }))
}

async function load() {
  if (!props.sourceId) return
  try {
    const result = await maskApi.list(props.sourceId)
    rows.value = result.items.map((item) => ({ ...item }))
  } catch (e) {
    message.error(errorMessage(e))
  }
}

async function loadBinding() {
  if (!props.sourceId) return
  policyLoading.value = true
  try {
    const [list, binding] = await Promise.all([listPolicies(), getBinding(props.sourceId)])
    policyOptions.value = list.items.map((policy) => ({ label: policy.name, value: policy.id }))
    if (binding.policy_id) {
      policyId.value = binding.policy_id
      const detail = await getPolicy(binding.policy_id)
      policyName.value = detail.name
      policyRules.value = detail.rules
    } else {
      policyId.value = undefined
      policyName.value = ''
      policyRules.value = []
    }
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    policyLoading.value = false
  }
}

/** §37.2：绑定/解绑立即生效，下一调用即按新策略掩码。 */
async function onBind(value: unknown) {
  try {
    const bound = typeof value === 'string' && value ? value : null
    await setBinding(props.sourceId, bound)
    message.success(t('masks.policyBound'))
    await loadBinding()
  } catch (e) {
    message.error(errorMessage(e))
  }
}

async function loadScopeOptions() {
  try {
    const catalog = await datasourceApi.getTables(props.sourceId)
    schemaOptions.value = catalog.schemas.map((schema) => ({ label: schema, value: schema }))
    tableOptions.value = catalog.tables.map((table) => ({
      label: `${table.schema}.${table.name}`,
      value: `${table.schema}::${table.name}`,
    }))
  } catch {
    schemaOptions.value = []
    tableOptions.value = []
  }
}

watch(
  () => props.open,
  (open) => {
    if (!open) return
    draft.value = ''
    rows.value = []
    scopeSchemas.value = []
    scopeTables.value = []
    void load()
    void loadBinding()
    void loadScopeOptions()
  },
  { immediate: true },
)

function add() {
  const column = draft.value.trim().toLowerCase()
  if (!column) return
  if (rows.value.some((row) => row.column === column)) {
    message.warning(t('masks.duplicate'))
    return
  }
  rows.value.push({ column, strategy: 'full' })
  draft.value = ''
}

function openPreview(record: ColumnMask) {
  previewRow.value = record
  previewValue.value = ''
  previewResult.value = null
  previewDone.value = false
  previewOpen.value = true
}

async function runPreview() {
  const row = previewRow.value
  if (!row) return
  previewing.value = true
  try {
    const res = await maskApi.preview(props.sourceId, {
      column: row.column,
      value: previewValue.value,
      strategy: row.strategy,
    })
    previewResult.value = res.masked
    previewDone.value = true
  } catch (e) {
    previewDone.value = false
    message.error(errorMessage(e))
  } finally {
    previewing.value = false
  }
}

function toggleSuggestion(column: string) {
  const index = selectedSuggestionKeys.value.indexOf(column)
  if (index >= 0) selectedSuggestionKeys.value.splice(index, 1)
  else selectedSuggestionKeys.value.push(column)
}

async function openSuggestions() {
  suggestLoading.value = true
  try {
    const tables = Array.from(new Set(scopeTables.value.map((key) => key.split('::')[1])))
    const result = await suggestionApi.suggest(props.sourceId, {
      use_ai: useAi.value,
      schemas: scopeSchemas.value,
      tables,
    })
    suggestions.value = result.items
    selectedSuggestionKeys.value = []
    strategyDraft.value = Object.fromEntries(
      result.items.map((item) => [item.column, item.suggested_strategy]),
    )
    suggestAiError.value = result.ai_error ?? ''
    if (!result.items.length) {
      if (result.ai_error) message.warning(t('masks.suggestAiError', { code: result.ai_error }))
      else message.info(t('masks.suggestEmpty'))
      return
    }
    if (result.truncated) message.warning(t('masks.suggestTruncated'))
    suggestOpen.value = true
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    suggestLoading.value = false
  }
}

async function applySuggestions() {
  if (!selectedSuggestionKeys.value.length) return
  const selected = selectedRules()
  applying.value = true
  try {
    const result = await suggestionApi.apply(props.sourceId, selected)
    rows.value = result.items.map((item) => ({ ...item }))
    suggestions.value = []
    selectedSuggestionKeys.value = []
    suggestOpen.value = false
    message.success(t('masks.suggestApplied', { n: selected.length }))
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    applying.value = false
  }
}

function openPolicySave() {
  if (!selectedSuggestionKeys.value.length) return
  policyNameDraft.value = ''
  bindAfterSave.value = true
  policySaveOpen.value = true
}

async function saveAsPolicySet() {
  const name = policyNameDraft.value.trim()
  if (!name) {
    message.warning(t('masks.policySetNameRequired'))
    return
  }
  const rules = selectedRules()
  policySaving.value = true
  try {
    const created = await createPolicy({ name, rules })
    if (bindAfterSave.value) await setBinding(props.sourceId, created.id)
    message.success(t('masks.policySetSaved', { name }))
    policySaveOpen.value = false
    await loadBinding()
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    policySaving.value = false
  }
}

async function save() {
  saving.value = true
  try {
    const result = await maskApi.replace(props.sourceId, rows.value)
    rows.value = result.items.map((item) => ({ ...item }))
    message.success(t('masks.saved'))
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    saving.value = false
  }
}
</script>

<style scoped>
.danger {
  color: #cf1322;
}

.binding-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.binding-label {
  color: var(--app-text-secondary);
}

.policy-rules {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.preview-label {
  color: var(--app-text-tertiary, rgb(0 0 0 / 45%));
}

.preview-result code {
  background: var(--app-fill, rgb(0 0 0 / 4%));
  border-radius: 4px;
  padding: 2px 6px;
  word-break: break-all;
}

.more {
  color: var(--app-text-tertiary);
}

.conflict {
  margin-left: 6px;
}
</style>
