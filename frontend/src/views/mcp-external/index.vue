<template>
  <AppListPage
    :title="$t('mcpExternal.title')"
    :data-source="targets"
    :loading="loading"
    :error="error"
    row-key="id"
    :pagination="pagination"
    @change="onTableChange"
    @retry="load"
  >
    <template #extra>
      <a-button type="primary" data-testid="ext-create" @click="openCreate">
        <template #icon><PlusOutlined /></template>
        {{ $t('mcpExternal.create') }}
      </a-button>
    </template>

    <a-table-column key="name" :title="$t('mcpExternal.name')" data-index="name" :sorter="byString('name')" />
    <a-table-column key="transport" :title="$t('mcpExternal.transport')" :width="100">
      <template #default="{ record }">
        <a-tag color="blue">{{ record.transport }}</a-tag>
      </template>
    </a-table-column>
    <a-table-column key="url" :title="$t('mcpExternal.url')" data-index="url" />
    <a-table-column key="enabled" :title="$t('mcpExternal.enabled')" :width="80">
      <template #default="{ record }">
        <a-tag :color="record.enabled ? 'success' : 'default'">
          {{ record.enabled ? $t('common.enabled') : $t('common.disabled') }}
        </a-tag>
      </template>
    </a-table-column>
    <a-table-column key="created_at" :title="$t('mcpExternal.createdAt')" :sorter="byDate('created_at')">
      <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
    </a-table-column>
    <a-table-column key="actions" :title="$t('common.actions')" :width="100">
      <template #default="{ record }">
        <a-popconfirm
          :title="$t('mcpExternal.deleteConfirm', { name: record.name })"
          @confirm="onDelete(record)"
        >
          <a class="danger">{{ $t('common.delete') }}</a>
        </a-popconfirm>
      </template>
    </a-table-column>
  </AppListPage>

  <a-drawer :open="drawerOpen" :title="$t('mcpExternal.create')" :width="480" @close="close">
    <a-form ref="formRef" layout="vertical" :model="form">
      <a-form-item
        :label="$t('mcpExternal.name')"
        name="name"
        :rules="[{ required: true, message: $t('mcpExternal.nameRequired') }]"
      >
        <a-input v-model:value="form.name" data-testid="ext-name" :placeholder="$t('mcpExternal.nameHint')" />
      </a-form-item>
      <a-form-item
        :label="$t('mcpExternal.url')"
        name="url"
        :rules="[{ required: true, message: $t('mcpExternal.urlRequired') }]"
      >
        <a-input v-model:value="form.url" data-testid="ext-url" placeholder="https://..." />
      </a-form-item>
      <a-form-item :label="$t('mcpExternal.transport')" :extra="$t('mcpExternal.httpOnlyHint')">
        <!-- 本期只支持 http：其它传输形态在接口入口即 400（interfaces §18.3），故不提供选择项。 -->
        <span data-testid="ext-transport">HTTP</span>
      </a-form-item>
      <a-form-item :label="$t('mcpExternal.enabled')">
        <a-switch v-model:checked="form.enabled" data-testid="ext-enabled" />
      </a-form-item>
    </a-form>
    <template #footer>
      <a-space>
        <a-button @click="close">{{ $t('common.cancel') }}</a-button>
        <a-button type="primary" :loading="saving" data-testid="ext-save" @click="onSave">
          {{ $t('common.save') }}
        </a-button>
      </a-space>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { PlusOutlined } from '@ant-design/icons-vue'
import type { FormInstance } from 'ant-design-vue'
import AppListPage from '@/components/AppListPage.vue'
import { byDate, byString, useClientPagination } from '@/composables/useTableQuery'
import * as mcpApi from '@/api/mcp'
import { errorMessage } from '@/utils/errorMessage'
import type { ExternalTarget, ExternalTargetPayload } from '@/types/mcp'

const { t } = useI18n()
const formRef = ref<FormInstance>()
const loading = ref(false)
const saving = ref(false)
const targets = ref<ExternalTarget[]>([])
const error = ref('')
const drawerOpen = ref(false)
// 后端 `GET /api/v1/mcp/external` 无分页参数（一次性返回全部），客户端分页兜底
const { pagination, onTableChange } = useClientPagination(targets)

const form = reactive({
  name: '',
  url: '',
  enabled: true,
})

async function load() {
  loading.value = true
  error.value = ''
  try {
    targets.value = await mcpApi.listExternal()
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

function openCreate() {
  form.name = ''
  form.url = ''
  form.enabled = true
  drawerOpen.value = true
}

function close() {
  drawerOpen.value = false
}

async function onSave() {
  try {
    await formRef.value?.validate()
  } catch {
    return
  }
  saving.value = true
  try {
    const payload: ExternalTargetPayload = {
      name: form.name,
      url: form.url,
      // 本期唯一支持的传输形态（§18.3）；后端对其它形态返回 400。
      transport: 'http',
      enabled: form.enabled,
    }
    await mcpApi.createExternal(payload)
    message.success(t('common.save'))
    close()
    await load()
  } finally {
    saving.value = false
  }
}

async function onDelete(record: ExternalTarget) {
  await mcpApi.removeExternal(record.id)
  // 先本地移除再回源：删除已成功，界面不该等第二次 GET 才消失（也避免慢响应期间误以为没删掉）。
  targets.value = targets.value.filter((target) => target.id !== record.id)
  message.success(t('common.delete'))
  await load()
}

onMounted(load)
</script>

<style scoped>
.danger {
  color: var(--app-error);
}
</style>
