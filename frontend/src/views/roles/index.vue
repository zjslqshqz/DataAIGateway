<template>
  <AppListPage
    :title="$t('roles.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="_key"
    size="small"
    @retry="loadGrants"
  >
    <template #filters>
      <a-form layout="inline">
        <a-form-item :label="$t('roles.role')">
          <a-select v-model:value="role" style="width: 180px" @change="loadGrants">
            <a-select-option v-for="r in EDITABLE_ROLES" :key="r" :value="r">
              {{ $t(`roles.role_${r}`) }}
            </a-select-option>
          </a-select>
        </a-form-item>
        <a-form-item>
          <a-button :disabled="!role" :loading="loading" @click="loadGrants">
            {{ $t('common.refresh') }}
          </a-button>
        </a-form-item>
        <a-form-item>
          <a-button :disabled="!hasGrants" :loading="saving" @click="reset">
            {{ $t('roles.reset') }}
          </a-button>
        </a-form-item>
      </a-form>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon :message="$t('roles.hint')">
        <template #description>{{ $t('roles.adminLocked') }}</template>
      </a-alert>
    </template>

    <a-table-column key="kind" :title="$t('roles.kind')" :width="160">
      <template #default="{ record }">
        <a-select v-model:value="record.kind" style="width: 100%" @change="onKindChange(record)">
          <a-select-option v-for="k in GRANT_KINDS" :key="k" :value="k">
            {{ $t(`roles.kind_${k}`) }}
          </a-select-option>
        </a-select>
      </template>
    </a-table-column>
    <a-table-column key="target" :title="$t('roles.target')" :sorter="byString('target')">
      <template #default="{ record }">
        <a-select
          v-if="record.kind === 'operation'"
          v-model:value="record.target"
          style="width: 100%"
          :placeholder="$t('roles.pickTarget')"
        >
          <a-select-option v-for="op in OPERATIONS" :key="op" :value="op">{{ op }}</a-select-option>
        </a-select>
        <a-select
          v-else-if="record.kind === 'tool'"
          v-model:value="record.target"
          style="width: 100%"
          :placeholder="$t('roles.pickTarget')"
        >
          <a-select-option v-for="tool in DATA_SOURCE_TOOLS" :key="tool" :value="tool">
            {{ tool }}
          </a-select-option>
        </a-select>
        <a-auto-complete
          v-else
          v-model:value="record.target"
          style="width: 100%"
          :options="datasourceOptions"
          :placeholder="$t('roles.pickDatasource')"
        />
      </template>
    </a-table-column>
    <a-table-column key="allow" :title="$t('roles.allow')" :width="100">
      <template #default="{ record }">
        <a-switch v-model:checked="record.allow" />
      </template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="100">
      <template #default="{ index }">
        <a-button size="small" danger @click="removeRow(index)">
          {{ $t('roles.remove') }}
        </a-button>
      </template>
    </a-table-column>

    <template #append>
      <div class="footer">
        <a-button :disabled="!role" @click="addRow">{{ $t('roles.add') }}</a-button>
        <a-button type="primary" :disabled="!isDirty" :loading="saving" @click="save">
          {{ $t('common.save') }}
        </a-button>
        <span class="note">{{ $t('roles.emptyNote') }}</span>
      </div>
    </template>
  </AppListPage>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import AppListPage from '@/components/AppListPage.vue'
import * as datasourceApi from '@/api/datasource'
import * as rolesApi from '@/api/roles'
import { errorMessage } from '@/utils/errorMessage'
import { EDITABLE_ROLES, GRANT_KINDS, OPERATIONS, type GrantKind } from '@/types/roles'
import { DATA_SOURCE_TOOLS } from '@/utils/mcpTools'
import { byString } from '@/composables/useTableQuery'

/** A locally editable row; `_key` keeps the table's row identity stable. */
interface GrantRow {
  _key: string
  kind: GrantKind
  target: string
  allow: boolean
}

const { t } = useI18n()

// 授权矩阵是可编辑表单（行随增删变化），且每角色授权条数有界（数据源×3 + 工具 +
// 操作），不加分页：客户端翻页会把「新增一条」与其它行的编辑上下文拆散。
const role = ref<string>('viewer')
const rows = ref<GrantRow[]>([])
const loading = ref(false)
const error = ref('')
const saving = ref(false)
const datasourceOptions = ref<{ value: string }[]>([])
/** Serialised server state, to tell whether the form has been touched. */
const baseline = ref('[]')

let nextKey = 0
const keyOf = () => `g${nextKey++}`

const hasGrants = computed(() => rows.value.length > 0)

/** Rows are normalised before comparing so key churn can't mark the form dirty. */
function snapshot(list: GrantRow[]): string {
  return JSON.stringify(list.map((r) => [r.kind, r.target, r.allow]))
}

const isDirty = computed(() => snapshot(rows.value) !== baseline.value)

function toRow(grant: { kind: GrantKind; target: string; allow: boolean }): GrantRow {
  return { _key: keyOf(), kind: grant.kind, target: grant.target, allow: grant.allow }
}

/** A different kind makes the previous target meaningless. */
function onKindChange(record: GrantRow) {
  record.target = ''
}

function addRow() {
  rows.value = [...rows.value, toRow({ kind: 'operation', target: '', allow: true })]
}

function removeRow(index: number) {
  rows.value = rows.value.filter((_, i) => i !== index)
}

async function loadDatasources() {
  try {
    const page = await datasourceApi.list({ page: 1, page_size: 100 })
    datasourceOptions.value = page.items.map((ds) => ({ value: ds.id }))
  } catch {
    // Options are a convenience; a free-text target stays possible.
    datasourceOptions.value = []
  }
}

async function loadGrants() {
  if (!role.value) return
  loading.value = true
  error.value = ''
  try {
    const data = await rolesApi.getGrants(role.value)
    rows.value = data.grants.map(toRow)
    baseline.value = snapshot(rows.value)
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

async function apply(grants: GrantRow[]) {
  saving.value = true
  try {
    const data = await rolesApi.updateGrants(
      role.value,
      grants.map((r) => ({ kind: r.kind, target: r.target, allow: r.allow })),
    )
    rows.value = data.grants.map(toRow)
    baseline.value = snapshot(rows.value)
    message.success(t('roles.saved'))
  } finally {
    saving.value = false
  }
}

function save() {
  const blank = rows.value.find((r) => !r.target)
  if (blank) {
    message.warning(t('roles.targetRequired'))
    return
  }
  return apply(rows.value)
}

function reset() {
  return apply([])
}

onMounted(async () => {
  await Promise.all([loadDatasources(), loadGrants()])
})
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}

.footer {
  margin-top: 16px;
  display: flex;
  align-items: center;
  gap: 8px;
}

.note {
  color: var(--app-text-tertiary);
  font-size: 12px;
}
</style>
