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
import { deleteTag, listTags, renameTag, type TagItem } from '@/api/tags'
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
</style>
