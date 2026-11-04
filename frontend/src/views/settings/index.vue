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
      </a-tabs>
    </a-card>
  </PageContainer>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import ThemeSettings from './theme.vue'
import * as settingsApi from '@/api/settings'
import type { SystemSettings } from '@/types/settings'

const { t } = useI18n()
const active = ref('theme')
const loading = ref(false)
const saving = ref(false)
const settings = ref<SystemSettings>({})
const globalQps = ref(100)
const perDsQps = ref(20)
const auditEnabled = ref(true)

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

onMounted(load)
</script>

<style scoped>
.rate-form {
  max-width: 360px;
}
</style>
