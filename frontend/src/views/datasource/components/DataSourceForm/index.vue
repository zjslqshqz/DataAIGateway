<template>
  <FormDrawer
    :open="open"
    :title="editing ? $t('datasource.edit') : $t('datasource.create')"
    :width="560"
    @update:open="emit('update:open', $event)"
    @submit="onSave"
  >
    <a-form ref="formRef" layout="vertical" :model="form">
      <a-divider orientation="left">{{ $t('datasource.sectionBasic') }}</a-divider>
      <a-form-item
        :label="$t('datasource.id')"
        name="id"
        :rules="[{ required: true, message: $t('datasource.idRequired') }]"
      >
        <a-input v-model:value="form.id" data-testid="ds-id" :disabled="!!editing" />
      </a-form-item>
      <a-form-item
        :label="$t('datasource.name')"
        name="name"
        :rules="[{ required: true, message: $t('datasource.nameRequired') }]"
      >
        <a-input v-model:value="form.name" data-testid="ds-name" />
      </a-form-item>
      <a-form-item :label="$t('datasource.type')" name="db_type">
        <a-select v-model:value="form.db_type">
          <a-select-option v-for="tp in TYPES" :key="tp" :value="tp">{{ tp }}</a-select-option>
        </a-select>
      </a-form-item>
      <a-form-item :label="$t('datasource.tags')" :extra="$t('datasource.tagsHint')">
        <a-select
          v-model:value="form.tags"
          mode="tags"
          data-testid="ds-tags"
          :placeholder="$t('datasource.tagsPlaceholder')"
          :options="tagOptions"
          :token-separators="[',']"
        />
      </a-form-item>

      <a-divider orientation="left">{{ $t('datasource.sectionConnection') }}</a-divider>
      <template v-if="form.db_type !== 'sqlite'">
        <a-row :gutter="12">
          <a-col :span="16">
            <a-form-item :label="$t('datasource.host')" name="host">
              <a-input v-model:value="form.host" data-testid="ds-host" />
            </a-form-item>
          </a-col>
          <a-col :span="8">
            <a-form-item :label="$t('datasource.port')" name="port">
              <a-input-number
                v-model:value="form.port"
                data-testid="ds-port"
                :min="1"
                :max="65535"
                style="width: 100%"
              />
            </a-form-item>
          </a-col>
        </a-row>
      </template>
      <a-form-item :label="$t('datasource.database')" name="database">
        <a-input v-model:value="form.database" data-testid="ds-database" />
      </a-form-item>
      <a-form-item v-if="form.db_type !== 'sqlite'" :label="$t('datasource.username')" name="username">
        <a-input v-model:value="form.username" data-testid="ds-username" />
      </a-form-item>

      <a-divider orientation="left">{{ $t('datasource.sectionCredential') }}</a-divider>
      <!-- 默认「账号 + 密码」：明文仅入站，服务端加密落库（v2 §9.3 / D1） -->
      <a-form-item
        v-if="mode === 'password'"
        :label="$t('datasource.password')"
        :help="hasStoredPassword ? $t('datasource.passwordKeepHint') : undefined"
      >
        <a-input-password
          v-model:value="password"
          autocomplete="new-password"
          data-testid="ds-password"
          :placeholder="hasStoredPassword ? $t('datasource.passwordKeepPlaceholder') : ''"
        />
      </a-form-item>

      <!-- env / vault / k8s 收进「高级」（D2） -->
      <a-collapse v-model:active-key="advancedOpen" :bordered="false">
        <a-collapse-panel key="advanced" :header="$t('datasource.advanced')">
          <a-form-item :label="$t('datasource.credentialType')">
            <a-radio-group v-model:value="mode" button-style="solid" size="small">
              <a-radio-button value="password">{{ $t('datasource.credentialPassword') }}</a-radio-button>
              <a-radio-button value="env">{{ $t('datasource.credentialEnvRef') }}</a-radio-button>
              <a-radio-button value="vault">{{ $t('datasource.credentialVault') }}</a-radio-button>
              <a-radio-button value="k8s">{{ $t('datasource.credentialK8s') }}</a-radio-button>
            </a-radio-group>
          </a-form-item>

          <a-form-item
            v-if="mode === 'env'"
            :label="$t('datasource.credentialEnv')"
            name="credentialEnvVar"
            :rules="[
              { required: true, message: $t('datasource.credentialEnvRequired') },
              { validator: envVarValidator },
            ]"
          >
            <a-input v-model:value="cred.var" placeholder="PROD_PG_PASSWORD" />
          </a-form-item>
          <template v-else-if="mode === 'vault'">
            <a-form-item :label="$t('datasource.credentialVaultPath')">
              <a-input v-model:value="cred.path" placeholder="secret/data/platform/pg" />
            </a-form-item>
            <a-form-item :label="$t('datasource.credentialVaultKey')">
              <a-input v-model:value="cred.key" placeholder="password" />
            </a-form-item>
          </template>
          <template v-else-if="mode === 'k8s'">
            <a-form-item :label="$t('datasource.credentialK8sNamespace')">
              <a-input v-model:value="cred.namespace" />
            </a-form-item>
            <a-form-item :label="$t('datasource.credentialK8sName')">
              <a-input v-model:value="cred.name" />
            </a-form-item>
            <a-form-item :label="$t('datasource.credentialK8sKey')">
              <a-input v-model:value="cred.key" />
            </a-form-item>
          </template>
          <a-alert v-else type="info" show-icon :message="$t('datasource.passwordModeHint')" />
        </a-collapse-panel>
      </a-collapse>

      <a-divider orientation="left">{{ $t('datasource.poolConfig') }}</a-divider>
      <a-row :gutter="12">
        <a-col :span="12">
          <a-form-item :label="$t('datasource.maxConnections')">
            <a-input-number v-model:value="form.pool_config.max_connections" :min="1" style="width: 100%" />
          </a-form-item>
        </a-col>
        <a-col :span="12">
          <a-form-item :label="$t('datasource.acquireTimeout')">
            <a-input-number
              v-model:value="form.pool_config.acquire_timeout_secs"
              :min="1"
              style="width: 100%"
            />
          </a-form-item>
        </a-col>
      </a-row>

      <a-form-item :label="$t('datasource.readonly')">
        <a-switch v-model:checked="form.readonly" data-testid="ds-readonly" />
      </a-form-item>
      <!-- 特权写开关（interfaces.md §20.7 #3）：默认关、开启需二次确认、与只读互斥 -->
      <a-form-item :label="$t('datasource.writeEnabled')" :help="$t('datasource.writeEnabledHint')">
        <a-switch
          v-model:checked="form.write_enabled"
          data-testid="ds-write-enabled"
          @change="onWriteEnabledChange"
        />
        <a-tag v-if="form.write_enabled" color="red" style="margin-left: 8px">
          {{ $t('datasource.writeEnabledBadge') }}
        </a-tag>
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
      <!-- 三个按钮必须包 a-space：覆盖默认 footer 后丢失了默认的按钮间距。 -->
      <a-space>
        <a-button @click="close">{{ $t('common.cancel') }}</a-button>
        <a-button data-testid="ds-test" :loading="testing" @click="onTest">{{
          $t('datasource.testConnection')
        }}</a-button>
        <a-button type="primary" data-testid="ds-save" :loading="saving" @click="onSave">{{
          $t('common.save')
        }}</a-button>
      </a-space>
    </template>
  </FormDrawer>
</template>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { message, Modal } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import type { FormInstance } from 'ant-design-vue'
import FormDrawer from '@/components/FormDrawer.vue'
import * as dsApi from '@/api/datasource'
import { listTags } from '@/api/tags'
import { useDataSourceStore } from '@/stores/datasource'
import type {
  CredentialMode,
  CredentialRef,
  DataSource,
  DataSourcePayload,
  DataSourceType,
  TestConnectionResult,
} from '@/types/datasource'

const TYPES: DataSourceType[] = ['postgres', 'mysql', 'sqlite']

const props = defineProps<{ open: boolean; editing?: DataSource | null }>()
const emit = defineEmits<{ (e: 'update:open', v: boolean): void; (e: 'saved'): void }>()

const { t } = useI18n()
const store = useDataSourceStore()
const formRef = ref<FormInstance>()
const saving = ref(false)
const testing = ref(false)
const tagOptions = ref<{ label: string; value: string }[]>([])

const mode = ref<CredentialMode>('password')
const password = ref('')
const advancedOpen = ref<string[]>([])
const cred = reactive({ var: '', path: '', key: '', namespace: '', name: '' })

const isEditing = computed(() => !!props.editing)
const hasStoredPassword = computed(() => Boolean(props.editing?.has_password))

// 环境变量名必须是合法标识符（字母/下划线开头，仅字母数字下划线），
// 避免把密码等误填进「变量名」导致后端永远解析不到凭证。
const ENV_VAR_RE = /^[A-Za-z_][A-Za-z0-9_]*$/
function envVarValidator(_rule: unknown, value: unknown) {
  const v = typeof value === 'string' ? value : ''
  if (!v) return Promise.resolve()
  return ENV_VAR_RE.test(v) ? Promise.resolve() : Promise.reject(t('datasource.credentialEnvInvalid'))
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
    write_enabled: false,
    allowed_schemas: [],
    tags: [],
    status: 'enabled',
  }
}

const form = reactive<DataSource>(emptyForm())

watch(
  () => props.open,
  (open) => {
    if (!open) return
    Object.assign(form, emptyForm(), props.editing ?? {})
    form.pool_config = { ...(props.editing?.pool_config ?? { max_connections: 10, acquire_timeout_secs: 5 }) }
    form.allowed_schemas = [...(props.editing?.allowed_schemas ?? [])]
    form.tags = [...(props.editing?.tags ?? [])]
    password.value = ''
    void loadTagOptions()

    // 编辑存量 env/vault/k8s 数据源时回显对应方式；其余默认「账号密码」（D2）
    const refType = props.editing?.credential_ref?.type
    if (refType === 'env' || refType === 'vault' || refType === 'k8s') {
      mode.value = refType
      advancedOpen.value = ['advanced']
    } else {
      mode.value = 'password'
      advancedOpen.value = []
    }
    const r = (props.editing?.credential_ref ?? {}) as unknown as Record<string, unknown>
    cred.var = (r.var as string) ?? ''
    cred.path = (r.path as string) ?? ''
    cred.key = (r.key as string) ?? ''
    cred.namespace = (r.namespace as string) ?? ''
    cred.name = (r.name as string) ?? ''
  },
)

// §20.2 #2：`write_enabled = true` 要求 `readonly = false`。开启只读时自动收回写开关，
// 避免表单拼出后端必然 400 的组合。
watch(
  () => form.readonly,
  (readonly) => {
    if (readonly) form.write_enabled = false
  },
)

/**
 * 特权写开关（interfaces.md §20.7 #3）：开启前二次确认，只读数据源直接拒绝。
 * `v-model` 已经把值改成 true，所以拒绝 / 取消路径要回滚。
 */
function onWriteEnabledChange(checked: boolean | string | number) {
  if (!checked) return
  if (form.readonly) {
    form.write_enabled = false
    message.error(t('datasource.writeEnabledRequiresWritable'))
    return
  }
  Modal.confirm({
    title: t('datasource.writeEnabledConfirmTitle'),
    content: t('datasource.writeEnabledConfirmBody'),
    okText: t('datasource.writeEnabledConfirmOk'),
    okType: 'danger',
    cancelText: t('common.cancel'),
    onOk: () => {
      form.write_enabled = true
    },
    onCancel: () => {
      form.write_enabled = false
    },
  })
}

async function loadTagOptions() {
  try {
    const res = await listTags()
    tagOptions.value = res.items.map((tag) => ({ label: tag.name, value: tag.name }))
  } catch {
    // 标签建议失败不阻断表单，仍可手输
  }
}

function buildCredentialRef(): CredentialRef {
  switch (mode.value) {
    case 'env':
      return { type: 'env', var: cred.var }
    case 'vault':
      return { type: 'vault', path: cred.path, key: cred.key }
    case 'k8s':
      return { type: 'k8s', namespace: cred.namespace, name: cred.name, key: cred.key }
    default:
      return { type: 'env', var: cred.var }
  }
}

function buildPayload(): DataSourcePayload {
  const payload: DataSourcePayload = {
    id: form.id,
    name: form.name,
    db_type: form.db_type,
    host: form.host,
    port: form.port,
    database: form.database,
    username: form.username,
    pool_config: { ...form.pool_config },
    readonly: form.readonly,
    write_enabled: Boolean(form.write_enabled),
    allowed_schemas: [...form.allowed_schemas],
    tags: [...(form.tags ?? [])],
    status: form.status,
  }
  if (mode.value === 'password') {
    // 编辑时留空 ⇒ 不修改已有密码（v2 §9.3）
    if (password.value) payload.password = password.value
  } else {
    payload.credential_ref = buildCredentialRef()
  }
  return payload
}

function close() {
  emit('update:open', false)
}

async function onSave() {
  try {
    await formRef.value?.validate()
  } catch {
    return
  }
  if (mode.value === 'password' && !isEditing.value && !password.value) {
    message.error(t('datasource.passwordRequired'))
    return
  }
  if (mode.value !== 'password') {
    const ref = buildCredentialRef() as unknown as Record<string, unknown>
    const missing = Object.entries(ref).some(([k, v]) => k !== 'type' && !v)
    if (missing) {
      message.error(t('datasource.credentialRequired'))
      return
    }
  }
  saving.value = true
  try {
    if (props.editing) {
      await store.update(form.id, buildPayload())
    } else {
      await store.create(buildPayload())
    }
    message.success(t('common.save'))
    emit('saved')
    close()
  } finally {
    saving.value = false
  }
}

function reportTest(res: TestConnectionResult) {
  if (res.status === 'healthy') message.success(t('datasource.testSuccess'))
  else message.error(res.error || t('datasource.testFailed'))
}

async function onTest() {
  // 密码模式无输入：新建必须先填密码；编辑留空则回退到「按已存凭据」测试
  if (mode.value === 'password' && !password.value) {
    if (!isEditing.value) {
      message.error(t('datasource.passwordRequired'))
      return
    }
    testing.value = true
    try {
      reportTest(await dsApi.testConnection(props.editing!.id))
    } finally {
      testing.value = false
    }
    return
  }

  testing.value = true
  try {
    const payload = buildPayload()
    // /datasources/test 无需 id，服务端临时生成
    delete (payload as { id?: string }).id
    reportTest(await dsApi.testConnectionPayload(payload))
  } finally {
    testing.value = false
  }
}
</script>
