<template>
  <AppListPage
    :title="$t('tenants.title')"
    :data-source="rows"
    :loading="loading"
    :error="error"
    row-key="id"
    size="small"
    :pagination="pagination"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-button type="primary" data-testid="tenant-create" @click="openCreate">
        <template #icon><PlusOutlined /></template>
        {{ $t('tenants.create') }}
      </a-button>
    </template>

    <template #prepend>
      <a-alert class="hint" type="info" show-icon :message="$t('tenants.hint')">
        <template #description>{{ $t('tenants.rules') }}</template>
      </a-alert>
    </template>

    <a-table-column key="id" :title="$t('tenants.id')" data-index="id" />
    <a-table-column key="name" :title="$t('tenants.name')" data-index="name" :sorter="byString('name')" />
    <a-table-column
      key="created_at"
      :title="$t('tenants.createdAt')"
      data-index="created_at"
      :sorter="byDate('created_at')"
    />
    <a-table-column key="actions" :title="$t('common.actions')" :width="240">
      <template #default="{ record }">
        <a @click="openRename(record)">{{ $t('common.edit') }}</a>
        <a-divider type="vertical" />
        <a-tooltip :title="deleteBlockReason(record)">
          <a-popconfirm
            :title="$t('tenants.deleteConfirm', { name: record.name })"
            :disabled="!canDelete(record)"
            @confirm="onDelete(record)"
          >
            <a :class="{ danger: canDelete(record), 'is-disabled': !canDelete(record) }">
              {{ $t('common.delete') }}
            </a>
          </a-popconfirm>
        </a-tooltip>
        <a-divider type="vertical" />
        <a-tooltip :title="deleteBlockReason(record)">
          <a
            data-testid="tenant-cascade"
            :class="{ danger: canDelete(record), 'is-disabled': !canDelete(record) }"
            @click="openCascade(record)"
          >
            {{ $t('tenants.cascadeDelete') }}
          </a>
        </a-tooltip>
      </template>
    </a-table-column>

    <template #empty>{{ $t('tenants.empty') }}</template>
  </AppListPage>

  <a-modal
    v-model:open="createOpen"
    :title="$t('tenants.create')"
    :confirm-loading="saving"
    :ok-text="$t('common.save')"
    :cancel-text="$t('common.cancel')"
    @ok="onCreate"
  >
    <a-form ref="createFormRef" layout="vertical" :model="createForm" :rules="createRules">
      <a-form-item name="id" :label="$t('tenants.id')">
        <a-input
          v-model:value="createForm.id"
          :placeholder="$t('tenants.idPlaceholder')"
          data-testid="tenant-id"
        />
      </a-form-item>
      <a-form-item name="name" :label="$t('tenants.name')">
        <a-input v-model:value="createForm.name" data-testid="tenant-name" />
      </a-form-item>
    </a-form>
  </a-modal>

  <a-modal
    v-model:open="renameOpen"
    :title="$t('tenants.rename')"
    :confirm-loading="saving"
    :ok-text="$t('common.save')"
    :cancel-text="$t('common.cancel')"
    @ok="onRename"
  >
    <a-form ref="renameFormRef" layout="vertical" :model="renameForm" :rules="renameRules">
      <a-form-item name="name" :label="$t('tenants.name')">
        <a-input v-model:value="renameForm.name" data-testid="tenant-rename-name" />
      </a-form-item>
    </a-form>
  </a-modal>

  <a-modal
    v-model:open="cascadeOpen"
    :title="$t('tenants.cascadeTitle', { name: cascadeTarget?.name ?? '' })"
    :confirm-loading="cascadeSaving"
    :ok-text="$t('tenants.cascadeDelete')"
    :cancel-text="$t('common.cancel')"
    :ok-button-props="{ danger: true, disabled: !cascadeMatches }"
    @ok="onCascade"
  >
    <a-alert
      type="error"
      show-icon
      :message="$t('tenants.cascadeWarn')"
      :description="$t('tenants.cascadeArchiveHint')"
    />
    <p class="cascade-tip">{{ $t('tenants.cascadeInputLabel', { id: cascadeTarget?.id ?? '' }) }}</p>
    <a-input
      v-model:value="cascadeInput"
      :placeholder="$t('tenants.cascadeInputPlaceholder')"
      data-testid="tenant-cascade-confirm"
    />
  </a-modal>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import type { FormInstance } from 'ant-design-vue'
import type { Rule } from 'ant-design-vue/es/form'
import AppListPage from '@/components/AppListPage.vue'
import { byDate, byString } from '@/composables/useTableQuery'
import * as tenantsApi from '@/api/tenant'
import { errorMessage } from '@/utils/errorMessage'
import type { Tenant } from '@/types/tenant'

/** 平台引导租户，禁删（契约 §5.4）。 */
const DEFAULT_TENANT = 'default'
/** 与后端 id 校验一致：`[A-Za-z0-9_-]`。 */
const ID_PATTERN = /^[A-Za-z0-9_-]+$/

const { t } = useI18n()

const rows = ref<Tenant[]>([])
const loading = ref(false)
const error = ref('')
const saving = ref(false)
const page = ref(1)
const pageSize = ref(20)
const total = ref(0)
const createOpen = ref(false)
const renameOpen = ref(false)
const cascadeOpen = ref(false)
const cascadeTarget = ref<Tenant | null>(null)
const cascadeInput = ref('')
const cascadeSaving = ref(false)
const createFormRef = ref<FormInstance>()
const renameFormRef = ref<FormInstance>()
const createForm = reactive<{ id: string; name: string }>({ id: '', name: '' })
const renameForm = reactive<{ id: string; name: string }>({ id: '', name: '' })

const createRules: Record<string, Rule[]> = {
  // `id` 选填：留空由服务端生成 UUID；填了就按后端同一套字符集校验。
  id: [{ pattern: ID_PATTERN, message: t('tenants.idInvalid') }],
  name: [{ required: true, message: t('tenants.nameRequired') }],
}
const renameRules: Record<string, Rule[]> = {
  name: [{ required: true, message: t('tenants.nameRequired') }],
}

function isDefaultTenant(record: Tenant): boolean {
  return record.id === DEFAULT_TENANT
}
function canDelete(record: Tenant): boolean {
  return !isDefaultTenant(record)
}
function deleteBlockReason(record: Tenant): string {
  return isDefaultTenant(record) ? t('tenants.defaultLocked') : ''
}

/** 级联删除需逐字符输入租户 id 才能确认（§5.4.1 的 `confirm` 同规则）。 */
const cascadeMatches = computed(() => !!cascadeTarget.value && cascadeInput.value === cascadeTarget.value.id)

/** 服务端分页（`docs/interfaces.md` §2）：`total` 来自响应，控件接管翻页与页大小。 */
const pagination = computed(() => ({
  current: page.value,
  pageSize: pageSize.value,
  total: total.value,
  showSizeChanger: true,
  showTotal: (totalCount: number) => `${totalCount}`,
}))

function onTableChange(p: any) {
  // 仅翻页 / 改页大小时重新拉取；点列头排序由表格在内存中完成（后端列表接口暂无排序参数）
  if (p.current === page.value && p.pageSize === pageSize.value) return
  page.value = p.current
  pageSize.value = p.pageSize
  load()
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    const res = await tenantsApi.list({ page: page.value, page_size: pageSize.value })
    rows.value = res.items
    total.value = res.total
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

/** 列表按 `created_at` 升序（后端 `list_page`），新租户落在末页 ⇒ 跳到末页展示它。 */
async function gotoLastPage() {
  await load()
  const last = Math.max(1, Math.ceil(total.value / pageSize.value))
  if (page.value !== last) {
    page.value = last
    await load()
  }
}

function openCreate() {
  createForm.id = ''
  createForm.name = ''
  createOpen.value = true
}

async function onCreate() {
  try {
    await createFormRef.value?.validate()
  } catch {
    return
  }
  saving.value = true
  try {
    await tenantsApi.create({ name: createForm.name, ...(createForm.id ? { id: createForm.id } : {}) })
    message.success(t('tenants.created'))
    createOpen.value = false
    await gotoLastPage()
  } catch {
    // 400（name 空 / id 非法）/ 409（id 重复）已由响应拦截器提示；保留弹窗让用户修改
  } finally {
    saving.value = false
  }
}

function openRename(record: Tenant) {
  renameForm.id = record.id
  renameForm.name = record.name
  renameOpen.value = true
}

async function onRename() {
  try {
    await renameFormRef.value?.validate()
  } catch {
    return
  }
  saving.value = true
  try {
    await tenantsApi.rename(renameForm.id, renameForm.name)
    message.success(t('tenants.renamed'))
    renameOpen.value = false
    await load()
  } catch {
    // 400 / 404 已由响应拦截器提示；保留弹窗
  } finally {
    saving.value = false
  }
}

function openCascade(record: Tenant) {
  // default 租户两个删除入口都禁用（后端 409，这里直接拦掉避免无效请求）
  if (!canDelete(record)) return
  cascadeTarget.value = record
  cascadeInput.value = ''
  cascadeOpen.value = true
}

async function onCascade() {
  const target = cascadeTarget.value
  if (!target || !cascadeMatches.value) return
  cascadeSaving.value = true
  try {
    const res = await tenantsApi.removeCascade(target.id)
    message.success(t('tenants.cascadeDone', { rows: res.archive.rows, path: res.archive.path }), 8)
    cascadeOpen.value = false
    if (page.value > 1 && rows.value.length === 1) {
      page.value -= 1
    }
    await load()
  } catch {
    // 400（confirm 不一致）/ 404 / 409（default、archive_dir 未配、仍有行）/ 500
    // 均由响应拦截器提示；保留弹窗，用户修正配置或重试后可再提交
  } finally {
    cascadeSaving.value = false
  }
}

async function onDelete(record: Tenant) {
  // 非空租户 / default 由后端 409 拒绝，提示由响应拦截器负责
  await tenantsApi.remove(record.id)
  message.success(t('tenants.deleted'))
  // 删空当前页且非首页时回退一页，避免停在空页
  if (page.value > 1 && rows.value.length === 1) {
    page.value -= 1
  }
  await load()
}

onMounted(load)
</script>

<style scoped>
.hint {
  margin-bottom: 16px;
}

.danger {
  color: var(--app-error);
}

.is-disabled {
  color: var(--app-text-tertiary);
  cursor: not-allowed;
}

.cascade-tip {
  margin: 16px 0 8px;
}
</style>
