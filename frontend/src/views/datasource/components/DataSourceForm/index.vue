<template>
  <a-drawer
    :open="open"
    :title="editing ? $t('datasource.edit') : $t('datasource.create')"
    :width="560"
    @close="close"
  >
    <a-form ref="formRef" layout="vertical" :model="form">
      <a-form-item
        :label="$t('datasource.id')"
        name="id"
        :rules="[{ required: true, message: $t('datasource.idRequired') }]"
      >
        <a-input v-model:value="form.id" :disabled="!!editing" />
      </a-form-item>
      <a-form-item
        :label="$t('datasource.name')"
        name="name"
        :rules="[{ required: true, message: $t('datasource.nameRequired') }]"
      >
        <a-input v-model:value="form.name" />
      </a-form-item>
      <a-form-item :label="$t('datasource.type')" name="db_type">
        <a-select v-model:value="form.db_type">
          <a-select-option v-for="tp in TYPES" :key="tp" :value="tp">{{ tp }}</a-select-option>
        </a-select>
      </a-form-item>

      <template v-if="form.db_type !== 'sqlite'">
        <a-row :gutter="12">
          <a-col :span="16">
            <a-form-item :label="$t('datasource.host')" name="host">
              <a-input v-model:value="form.host" />
            </a-form-item>
          </a-col>
          <a-col :span="8">
            <a-form-item :label="$t('datasource.port')" name="port">
              <a-input-number v-model:value="form.port" :min="1" :max="65535" style="width: 100%" />
            </a-form-item>
          </a-col>
        </a-row>
      </template>
      <a-form-item :label="$t('datasource.database')" name="database">
        <a-input v-model:value="form.database" />
      </a-form-item>
      <a-form-item v-if="form.db_type !== 'sqlite'" :label="$t('datasource.username')" name="username">
        <a-input v-model:value="form.username" />
      </a-form-item>

      <a-divider orientation="left">{{ $t('datasource.credential') }}</a-divider>
      <a-form-item :label="$t('datasource.credentialType')">
        <a-select v-model:value="form.credential_ref.type">
          <a-select-option value="env">{{ $t('datasource.credentialEnv') }}</a-select-option>
          <a-select-option value="vault">Vault</a-select-option>
          <a-select-option value="k8s">Kubernetes Secret</a-select-option>
          <a-select-option value="inline">{{ $t('datasource.credentialInline') }}</a-select-option>
        </a-select>
      </a-form-item>
      <a-form-item
        v-if="form.credential_ref.type === 'env'"
        :label="$t('datasource.credentialEnv')"
        name="credentialEnvVar"
        :rules="[
          { required: true, message: $t('datasource.credentialEnvRequired') },
          { validator: envVarValidator },
        ]"
      >
        <a-input v-model:value="form.credential_ref.var" placeholder="PROD_PG_PASSWORD" />
      </a-form-item>
      <template v-else-if="form.credential_ref.type === 'vault'">
        <a-form-item :label="$t('datasource.credentialVaultPath')">
          <a-input v-model:value="form.credential_ref.path" placeholder="secret/data/platform/pg" />
        </a-form-item>
        <a-form-item :label="$t('datasource.credentialVaultKey')">
          <a-input v-model:value="form.credential_ref.key" placeholder="password" />
        </a-form-item>
      </template>
      <template v-else-if="form.credential_ref.type === 'k8s'">
        <a-form-item :label="$t('datasource.credentialK8sNamespace')">
          <a-input v-model:value="form.credential_ref.namespace" />
        </a-form-item>
        <a-form-item :label="$t('datasource.credentialK8sName')">
          <a-input v-model:value="form.credential_ref.name" />
        </a-form-item>
        <a-form-item :label="$t('datasource.credentialK8sKey')">
          <a-input v-model:value="form.credential_ref.key" />
        </a-form-item>
      </template>
      <template v-else>
        <a-alert type="warning" show-icon :message="$t('datasource.credentialInlineWarning')" class="mb-2" />
        <a-form-item :label="$t('datasource.credentialValue')">
          <a-input-password v-model:value="form.credential_ref.value" />
        </a-form-item>
      </template>

      <a-divider orientation="left">{{ $t('datasource.poolConfig') }}</a-divider>
      <a-row :gutter="12">
        <a-col :span="12">
          <a-form-item :label="$t('datasource.maxConnections')">
            <a-input-number v-model:value="form.pool_config.max_connections" :min="1" style="width: 100%" />
          </a-form-item>
        </a-col>
        <a-col :span="12">
          <a-form-item :label="$t('datasource.acquireTimeout')">
            <a-input-number v-model:value="form.pool_config.acquire_timeout_secs" :min="1" style="width: 100%" />
          </a-form-item>
        </a-col>
      </a-row>

      <a-form-item :label="$t('datasource.readonly')">
        <a-switch v-model:checked="form.readonly" />
      </a-form-item>
      <a-form-item :label="$t('datasource.allowedSchemas')">
        <a-select
          v-model:value="form.allowed_schemas"
          mode="tags"
          :placeholder="$t('datasource.allowedSchemasPlaceholder')"
          style="width: 100%"
        />
      </a-form-item>
    </a-form>
    <template #footer>
      <a-button @click="close">{{ $t('common.cancel') }}</a-button>
      <a-button :loading="testing" @click="onTest">{{ $t('datasource.testConnection') }}</a-button>
      <a-button type="primary" :loading="saving" @click="onSave">{{ $t('common.save') }}</a-button>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
import { reactive, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import type { FormInstance } from 'ant-design-vue'
import * as dsApi from '@/api/datasource'
import { useDataSourceStore } from '@/stores/datasource'
import type { DataSource, DataSourceType } from '@/types/datasource'

const TYPES: DataSourceType[] = ['postgres', 'mysql', 'sqlite']

const props = defineProps<{ open: boolean; editing?: DataSource | null }>()
const emit = defineEmits<{ (e: 'update:open', v: boolean): void; (e: 'saved'): void }>()

const { t } = useI18n()
const store = useDataSourceStore()
const formRef = ref<FormInstance>()
const saving = ref(false)
const testing = ref(false)

// 环境变量名必须是合法标识符（字母/下划线开头，仅字母数字下划线），
// 避免把密码等误填进「变量名」导致后端永远解析不到凭证。
const ENV_VAR_RE = /^[A-Za-z_][A-Za-z0-9_]*$/
function envVarValidator(_rule: unknown, value: unknown) {
  const v = typeof value === 'string' ? value : ''
  if (!v) return Promise.resolve()
  return ENV_VAR_RE.test(v)
    ? Promise.resolve()
    : Promise.reject(t('datasource.credentialEnvInvalid'))
}

function emptyForm(): DataSource {
  return {
    id: '',
    name: '',
    db_type: 'postgres',
    host: '',
    port: 5432,
    database: '',
    username: '',
    credential_ref: { type: 'env', var: '' },
    pool_config: { max_connections: 10, acquire_timeout_secs: 5 },
    readonly: true,
    allowed_schemas: [],
    status: 'enabled',
  }
}

const form = reactive<DataSource>(emptyForm())

watch(
  () => props.open,
  (open) => {
    if (open) {
      Object.assign(form, emptyForm(), props.editing ?? {})
      form.credential_ref = { ...(props.editing?.credential_ref ?? { type: 'env', var: '' }) }
      form.pool_config = { ...(props.editing?.pool_config ?? { max_connections: 10, acquire_timeout_secs: 5 }) }
    }
  },
)

function close() {
  emit('update:open', false)
}

async function onSave() {
  try {
    await formRef.value?.validate()
  } catch {
    return
  }
  saving.value = true
  try {
    if (props.editing) {
      await store.update(form.id, { ...form })
    } else {
      await store.create({ ...form })
    }
    message.success(t('common.save'))
    emit('saved')
    close()
  } finally {
    saving.value = false
  }
}

async function onTest() {
  if (!props.editing) {
    message.info(t('common.save'))
    return
  }
  testing.value = true
  try {
    const res = await dsApi.testConnection(props.editing.id)
    if (res.status === 'healthy') message.success(t('datasource.testSuccess'))
    else message.error(res.error || t('datasource.testFailed'))
  } finally {
    testing.value = false
  }
}
</script>

<style scoped>
.mb-2 {
  margin-bottom: 12px;
}
</style>
