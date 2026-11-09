<template>
  <PageContainer :title="$t('settings.title')">
    <a-card :bordered="false" class="surface-card">
      <a-tabs v-model:active-key="active">
        <a-tab-pane key="theme" :tab="$t('settings.theme')">
          <ThemeSettings :model-value="settings['ui.theme'] as string" @change="onThemeChange" />
        </a-tab-pane>
        <a-tab-pane key="rate-limit" :tab="$t('settings.rateLimit')">
          <AsyncState :loading="loading">
            <a-form layout="vertical" class="rate-form">
              <a-form-item :label="$t('settings.globalQps')">
                <a-input-number v-model:value="globalQps" :min="1" />
              </a-form-item>
              <a-form-item
                :label="$t('settings.perDatasourceQps')"
                :extra="$t('settings.perDatasourceQpsHint')"
              >
                <a-input-number
                  v-model:value="perDsQps"
                  :min="0"
                  :precision="0"
                  data-testid="settings-per-ds-qps"
                />
              </a-form-item>
              <a-form-item :label="$t('settings.auditEnabled')">
                <a-switch v-model:checked="auditEnabled" />
              </a-form-item>
              <a-button
                type="primary"
                :loading="saving"
                data-testid="settings-save-rate-limit"
                @click="onSaveRateLimit"
              >
                {{ $t('common.save') }}
              </a-button>
            </a-form>
          </AsyncState>
        </a-tab-pane>
        <a-tab-pane key="tags" :tab="$t('settings.tags')">
          <div class="tag-toolbar">
            <a-button :loading="tagLoading" data-testid="settings-tags-refresh" @click="loadTags">
              {{ $t('common.refresh') }}
            </a-button>
          </div>
          <a-table
            :data-source="tags"
            row-key="name"
            size="small"
            :pagination="false"
            :loading="tagLoading"
            :locale="{ emptyText: $t('settings.tagsEmpty') }"
            data-testid="settings-tags-table"
          >
            <a-table-column key="name" :title="$t('settings.tagName')" data-index="name" />
            <a-table-column
              key="count"
              :title="$t('settings.tagCount')"
              data-index="datasource_count"
              :width="140"
            />
            <a-table-column key="actions" :title="$t('common.actions')" :width="180">
              <template #default="{ record }">
                <a @click="openTagRename(record)">{{ $t('common.edit') }}</a>
                <a-divider type="vertical" />
                <a-popconfirm :title="tagDeleteConfirm(record)" @confirm="onTagDelete(record)">
                  <a class="danger">{{ $t('common.delete') }}</a>
                </a-popconfirm>
              </template>
            </a-table-column>
          </a-table>
        </a-tab-pane>
        <a-tab-pane key="masks" :tab="$t('settings.maskPolicies')">
          <div class="tag-toolbar">
            <a-button type="primary" data-testid="mask-policy-create" @click="openPolicyCreate">
              {{ $t('settings.maskPolicyCreate') }}
            </a-button>
          </div>
          <a-table
            :data-source="policies"
            row-key="id"
            size="small"
            :pagination="false"
            :loading="policyLoading"
            :locale="{ emptyText: $t('settings.maskPoliciesEmpty') }"
            data-testid="mask-policies-table"
          >
            <a-table-column key="name" :title="$t('settings.maskPolicyName')" data-index="name" />
            <a-table-column
              key="rules"
              :title="$t('settings.maskPolicyRules')"
              data-index="rule_count"
              :width="140"
            />
            <a-table-column key="actions" :title="$t('common.actions')" :width="180">
              <template #default="{ record }">
                <a @click="openPolicyEdit(record)">{{ $t('common.edit') }}</a>
                <a-divider type="vertical" />
                <a-popconfirm
                  :title="$t('settings.maskPolicyDeleteConfirm', { name: record.name })"
                  @confirm="onPolicyDelete(record)"
                >
                  <a class="danger">{{ $t('common.delete') }}</a>
                </a-popconfirm>
              </template>
            </a-table-column>
          </a-table>
        </a-tab-pane>
      </a-tabs>
    </a-card>

    <a-modal
      v-model:open="tagRenameOpen"
      :title="$t('settings.tagRenameTitle')"
      :ok-text="$t('common.save')"
      :cancel-text="$t('common.cancel')"
      @ok="onTagRename"
    >
      <a-input v-model:value="tagRenameTo" data-testid="settings-tag-rename-input" />
    </a-modal>

    <a-modal
      v-model:open="policyOpen"
      :title="policyEditing ? $t('common.edit') : $t('settings.maskPolicyCreate')"
      :confirm-loading="policySaving"
      :ok-text="$t('common.save')"
      :cancel-text="$t('common.cancel')"
      width="560"
      @ok="onPolicySave"
    >
      <a-form layout="vertical">
        <a-form-item :label="$t('settings.maskPolicyName')">
          <a-input v-model:value="policyForm.name" :maxlength="64" data-testid="mask-policy-name" />
        </a-form-item>
        <a-form-item :label="$t('settings.maskPolicyMode')">
          <a-radio-group
            v-model:value="policyMode"
            data-testid="mask-policy-mode"
            @change="onPolicyModeChange"
          >
            <a-radio-button value="form" data-testid="mask-policy-mode-form">
              {{ $t('settings.maskPolicyModeForm') }}
            </a-radio-button>
            <a-radio-button value="json" data-testid="mask-policy-mode-json">
              {{ $t('settings.maskPolicyModeJson') }}
            </a-radio-button>
          </a-radio-group>
        </a-form-item>
        <a-form-item v-if="policyMode === 'json'" :label="$t('settings.maskPolicyRules')">
          <a-textarea
            v-model:value="policyJson"
            :rows="12"
            data-testid="mask-policy-json"
            @input="policyJsonError = ''"
          />
          <div class="json-hint">{{ $t('settings.maskPolicyJsonHint') }}</div>
          <a-alert
            v-if="policyJsonError"
            type="error"
            :message="policyJsonError"
            show-icon
            class="json-error"
          />
        </a-form-item>
        <a-form-item v-if="policyMode === 'form'" :label="$t('settings.maskPolicyRules')">
          <div v-for="(rule, idx) in policyForm.rules" :key="idx" class="rule-row">
            <a-input v-model:value="rule.column" :placeholder="$t('masks.column')" />
            <a-select v-model:value="rule.strategy" style="width: 140px">
              <a-select-option v-for="item in STRATEGIES" :key="item" :value="item">
                {{ $t(`masks.strategies.${item}`) }}
              </a-select-option>
            </a-select>
            <a class="danger" @click="policyForm.rules.splice(idx, 1)">
              {{ $t('common.delete') }}
            </a>
          </div>
          <a-button size="small" data-testid="mask-policy-add-rule" @click="addPolicyRule">
            {{ $t('settings.maskPolicyAddRule') }}
          </a-button>
        </a-form-item>
      </a-form>
    </a-modal>
  </PageContainer>
</template>

<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import ThemeSettings from './theme.vue'
import * as settingsApi from '@/api/settings'
import { deleteTag, listTags, renameTag, type TagItem } from '@/api/tags'
import {
  createPolicy,
  deletePolicy,
  getPolicy,
  listPolicies,
  updatePolicy,
  type MaskPolicySummary,
  type MaskRule,
  type MaskStrategy,
} from '@/api/maskPolicies'

const STRATEGIES: MaskStrategy[] = ['full', 'partial', 'null']
import type { SystemSettings } from '@/types/settings'

const { t } = useI18n()
const active = ref('theme')
const loading = ref(false)
const saving = ref(false)
const settings = ref<SystemSettings>({})
const globalQps = ref(100)
const perDsQps = ref(20)
const auditEnabled = ref(true)
const tags = ref<TagItem[]>([])
const tagLoading = ref(false)
const tagRenameOpen = ref(false)
const tagRenameTo = ref('')
const tagRenaming = ref('')

const policies = ref<MaskPolicySummary[]>([])
const policyLoading = ref(false)
const policyOpen = ref(false)
const policySaving = ref(false)
const policyEditing = ref<MaskPolicySummary | null>(null)
const policyForm = reactive<{ name: string; rules: MaskRule[] }>({ name: '', rules: [] })
type PolicyMode = 'form' | 'json'
const policyMode = ref<PolicyMode>('form')
const policyJson = ref('[]')
const policyJsonError = ref('')

async function load() {
  loading.value = true
  try {
    settings.value = await settingsApi.get()
    globalQps.value = Number(settings.value['rate_limit.global_qps'] ?? 100)
    perDsQps.value = Number(settings.value['rate_limit.per_datasource_qps'] ?? 20)
    auditEnabled.value = Boolean(settings.value['audit.enabled'] ?? true)
  } finally {
    loading.value = false
  }
}

async function loadTags() {
  tagLoading.value = true
  try {
    tags.value = (await listTags()).items
  } catch {
    tags.value = []
  } finally {
    tagLoading.value = false
  }
}

function openTagRename(record: TagItem) {
  tagRenaming.value = record.name
  tagRenameTo.value = record.name
  tagRenameOpen.value = true
}

async function loadPolicies() {
  policyLoading.value = true
  try {
    policies.value = (await listPolicies()).items
  } catch {
    policies.value = []
  } finally {
    policyLoading.value = false
  }
}

function formRules(): MaskRule[] {
  return policyForm.rules
    .filter((rule) => rule.column.trim())
    .map((rule) => ({ column: rule.column.trim(), strategy: rule.strategy }))
}

function parsePolicyJson(text: string): MaskRule[] {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    throw new Error(t('settings.maskPolicyJsonInvalid'))
  }
  if (!Array.isArray(parsed)) {
    throw new Error(t('settings.maskPolicyJsonInvalid'))
  }
  const seen = new Set<string>()
  return parsed.map((item, index) => {
    const suffix = ` (#${index + 1})`
    if (!item || typeof item !== 'object' || Array.isArray(item)) {
      throw new Error(t('settings.maskPolicyJsonInvalid') + suffix)
    }
    const record = item as Record<string, unknown>
    const column = typeof record.column === 'string' ? record.column.trim() : ''
    const strategy = record.strategy
    if (!column || !STRATEGIES.includes(strategy as MaskStrategy)) {
      throw new Error(t('settings.maskPolicyJsonInvalid') + suffix)
    }
    if (seen.has(column.toLowerCase())) {
      throw new Error(t('settings.maskPolicyJsonInvalid') + suffix)
    }
    seen.add(column.toLowerCase())
    return { column, strategy: strategy as MaskStrategy }
  })
}

function onPolicyModeChange(event: { target: { value?: unknown } }) {
  if (event.target.value === 'json') {
    policyJson.value = JSON.stringify(formRules(), null, 2)
    policyJsonError.value = ''
    return
  }
  try {
    policyForm.rules = parsePolicyJson(policyJson.value)
    policyJsonError.value = ''
  } catch (error) {
    policyJsonError.value = (error as Error).message
    policyMode.value = 'json'
  }
}

function addPolicyRule() {
  policyForm.rules.push({ column: '', strategy: 'full' })
}

function openPolicyCreate() {
  policyEditing.value = null
  policyForm.name = ''
  policyForm.rules = []
  policyMode.value = 'form'
  policyJson.value = '[]'
  policyJsonError.value = ''
  policyOpen.value = true
}

async function openPolicyEdit(record: MaskPolicySummary) {
  const detail = await getPolicy(record.id)
  policyEditing.value = record
  policyForm.name = detail.name
  policyForm.rules = detail.rules.map((rule) => ({ ...rule }))
  policyMode.value = 'form'
  policyJson.value = JSON.stringify(policyForm.rules, null, 2)
  policyJsonError.value = ''
  policyOpen.value = true
}

async function onPolicySave() {
  policySaving.value = true
  try {
    let rules: MaskRule[]
    if (policyMode.value === 'json') {
      try {
        rules = parsePolicyJson(policyJson.value)
      } catch (error) {
        policyJsonError.value = (error as Error).message
        return
      }
    } else {
      rules = formRules()
    }
    const body = { name: policyForm.name.trim(), rules }
    if (policyEditing.value) await updatePolicy(policyEditing.value.id, body)
    else await createPolicy(body)
    policyOpen.value = false
    message.success(t('settings.maskPolicySaved'))
    await loadPolicies()
  } finally {
    policySaving.value = false
  }
}

async function onPolicyDelete(record: MaskPolicySummary) {
  await deletePolicy(record.id)
  message.success(t('settings.maskPolicyDeleted'))
  await loadPolicies()
}

async function onTagRename() {
  const from = tagRenaming.value
  const to = tagRenameTo.value.trim()
  if (!from || !to) return
  await renameTag(from, to)
  tagRenameOpen.value = false
  message.success(t('settings.tagRenamed'))
  await loadTags()
}

function tagDeleteConfirm(record: TagItem) {
  return t('settings.tagDeleteConfirm', { name: record.name, n: record.datasource_count })
}

async function onTagDelete(record: TagItem) {
  await deleteTag(record.name, true)
  message.success(t('settings.tagDeleted'))
  await loadTags()
}

async function onSaveRateLimit() {
  saving.value = true
  try {
    settings.value = await settingsApi.update({
      'rate_limit.global_qps': globalQps.value,
      'rate_limit.per_datasource_qps': perDsQps.value,
      'audit.enabled': auditEnabled.value,
    })
    message.success(t('settings.saved'))
  } finally {
    saving.value = false
  }
}

async function onThemeChange(theme: string) {
  settings.value = await settingsApi.update({ 'ui.theme': theme })
  message.success(t('settings.saved'))
}

onMounted(() => {
  void load()
  void loadTags()
  void loadPolicies()
})
</script>

<style scoped>
.rate-form {
  max-width: 360px;
}

.tag-toolbar {
  margin-bottom: 12px;
}

.danger {
  color: var(--app-error);
}

.rule-row {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 8px;
}

.json-hint {
  margin-top: 6px;
  color: var(--app-text-secondary);
  font-size: 12px;
}

.json-error {
  margin-top: 8px;
}
</style>
