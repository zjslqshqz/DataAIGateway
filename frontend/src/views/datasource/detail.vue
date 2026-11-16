<template>
  <PageContainer :title="$t('datasource.basicInfo')">
    <a-card :bordered="false" class="surface-card">
      <AsyncState :loading="loading" :error="error" :retry="load">
        <a-descriptions bordered :column="2" size="middle">
          <a-descriptions-item :label="$t('datasource.id')">{{ data?.id }}</a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.name')">{{ data?.name }}</a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.type')">{{ data?.db_type }}</a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.host')"
            >{{ data?.host }}:{{ data?.port }}</a-descriptions-item
          >
          <a-descriptions-item :label="$t('datasource.database')">{{ data?.database }}</a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.username')">{{ data?.username }}</a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.credential')">
            <StatusTag v-if="data?.has_password" color="green">{{
              $t('datasource.credentialPassword')
            }}</StatusTag>
            <StatusTag v-else>{{ data?.credential_ref?.type || '-' }}</StatusTag>
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.readonly')">
            <StatusTag :color="data?.readonly ? 'green' : 'red'">
              {{ data?.readonly ? $t('common.yes') : $t('common.no') }}
            </StatusTag>
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.writeEnabled')">
            <StatusTag :color="data?.write_enabled ? 'red' : 'default'">
              {{ data?.write_enabled ? $t('datasource.writeEnabledBadge') : $t('common.no') }}
            </StatusTag>
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.status')">
            <a-badge
              :status="data?.status === 'enabled' ? 'success' : 'default'"
              :text="data?.status === 'enabled' ? $t('common.enabled') : $t('common.disabled')"
            />
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.allowedSchemas')" :span="2">
            <a-tag v-for="s in data?.allowed_schemas || []" :key="s">{{ s }}</a-tag>
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.poolStatus')" :span="2">
            max={{ data?.pool_config?.max_connections }} / acquire_timeout={{
              data?.pool_config?.acquire_timeout_secs
            }}s
          </a-descriptions-item>
          <a-descriptions-item :label="$t('datasource.lastHealth')" :span="2">
            <template v-if="health">
              <a-badge
                :status="health.healthy ? 'success' : 'error'"
                :text="health.healthy ? $t('dashboard.healthy') : $t('dashboard.unhealthy')"
              />
              <span v-if="health.latency_ms != null" class="latency">
                {{ health.latency_ms }} {{ $t('common.ms') }}
              </span>
              <span v-if="health.server_version" class="version" data-testid="ds-server-version">
                {{ $t('datasource.serverVersion') }} {{ health.server_version }}
              </span>
            </template>
            <span v-else>-</span>
          </a-descriptions-item>
        </a-descriptions>
        <div class="actions">
          <a-button @click="$router.back()">{{ $t('common.backHome') }}</a-button>
          <a-button type="primary" :loading="testing" @click="onTest">
            {{ $t('datasource.testConnection') }}
          </a-button>
        </div>
      </AsyncState>
    </a-card>
  </PageContainer>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import StatusTag from '@/components/StatusTag.vue'
import * as dsApi from '@/api/datasource'
import { errorMessage } from '@/utils/errorMessage'
import { mysqlLacksReadonlyTxn } from '@/utils/dbVersion'
import type { DataSource, DataSourceHealth } from '@/types/datasource'

const route = useRoute()
const { t } = useI18n()
const loading = ref(false)
const testing = ref(false)
const data = ref<DataSource | null>(null)
const error = ref('')
const health = ref<DataSourceHealth | null>(null)

async function load() {
  loading.value = true
  error.value = ''
  try {
    data.value = await dsApi.getDetail(String(route.params.id))
  } catch (e) {
    // 失败时展示错误态 + 重试，而非渲染一页空字段（FE2）
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

async function onTest() {
  testing.value = true
  try {
    const res = await dsApi.testConnection(String(route.params.id))
    const healthy = res.status === 'healthy'
    health.value = {
      datasource_id: String(route.params.id),
      healthy,
      latency_ms: res.latency_ms ?? undefined,
      error: res.error ?? undefined,
      server_version: res.server_version ?? undefined,
    }
    const version = res.server_version?.trim()
    if (healthy) {
      message.success(
        version ? t('datasource.testSuccessWithVersion', { version }) : t('datasource.testSuccess'),
      )
      if (data.value?.db_type === 'mysql' && version && mysqlLacksReadonlyTxn(version)) {
        message.warning(t('datasource.mysqlReadonlyFallback', { version }))
      }
    } else message.error(res.error || t('datasource.testFailed'))
  } finally {
    testing.value = false
  }
}

onMounted(load)
</script>

<style scoped>
.actions {
  margin-top: 16px;
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.latency {
  margin-left: 8px;
  color: var(--app-text-tertiary);
}

.version {
  margin-left: 8px;
  color: var(--app-text-tertiary);
}
</style>
