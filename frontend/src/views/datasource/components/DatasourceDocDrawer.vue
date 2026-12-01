<template>
  <a-drawer
    :open="open"
    :title="$t('docs.title', { name: sourceName })"
    width="960"
    @close="emit('update:open', false)"
  >
    <a-space direction="vertical" style="width: 100%" :size="12">
      <a-alert type="info" show-icon :message="$t('docs.hint')" />
      <a-alert
        v-if="index?.stale"
        type="warning"
        show-icon
        :message="$t('docs.staleHint')"
        data-testid="docs-stale"
      />

      <a-space wrap>
        <a-button
          type="primary"
          data-testid="docs-generate"
          :loading="generating"
          :disabled="index?.latest?.status === 'generating'"
          @click="onGenerate"
        >
          {{ $t('docs.generate') }}
        </a-button>
        <a-button data-testid="docs-check" :loading="checking" @click="onCheck">
          {{ $t('docs.check') }}
        </a-button>
        <a-checkbox v-model:checked="useAi" data-testid="docs-use-ai" :disabled="generating">
          {{ $t('docs.useAi') }}
        </a-checkbox>
        <span v-if="index?.published" class="meta">
          {{ $t('docs.publishedAt', { time: formatTime(index.published.published_at) }) }}
        </span>
      </a-space>

      <a-spin :spinning="loading">
        <template v-if="revision">
          <a-space wrap>
            <a-tag :color="statusColor(revision.status)" data-testid="docs-status">
              {{ $t(`docs.statuses.${revision.status}`) }}
            </a-tag>
            <span class="meta">{{ formatTime(revision.created_at) }}</span>
            <span class="meta">{{ $t('docs.tableCount', { n: revision.table_count }) }}</span>
            <a-tag v-if="revision.truncated" color="orange">{{ $t('docs.truncated') }}</a-tag>
          </a-space>
          <a-alert
            v-if="revision.error"
            type="error"
            show-icon
            :message="
              revision.error.startsWith('ai_')
                ? $t('docs.aiDegraded', { code: revision.error })
                : revision.error
            "
          />
          <a-alert
            v-if="revision.status === 'generating'"
            type="info"
            show-icon
            :message="$t('docs.generatingHint')"
          />

          <a-row :gutter="16">
            <a-col :span="9">
              <a-table
                :data-source="revision.tables"
                :row-key="rowKey"
                size="small"
                :pagination="false"
                data-testid="docs-table-list"
                :custom-row="tableRow"
                :locale="{ emptyText: $t('docs.noTables') }"
              >
                <a-table-column key="qualified" :title="$t('docs.table')">
                  <template #default="{ record }">
                    <span class="qualified">{{ qualified(record) }}</span>
                  </template>
                </a-table-column>
              </a-table>
            </a-col>
            <a-col :span="15">
              <template v-if="selected">
                <div class="editor-head">
                  <span class="qualified">{{ qualified(selected) }}</span>
                  <a-button
                    v-if="editable"
                    size="small"
                    type="primary"
                    data-testid="docs-save"
                    :loading="saving"
                    @click="onSave"
                  >
                    {{ $t('common.save') }}
                  </a-button>
                </div>
                <a-textarea
                  v-model:value="contentDraft"
                  class="doc-editor"
                  data-testid="docs-content"
                  :rows="22"
                  :disabled="!editable"
                  :placeholder="$t('docs.noContent')"
                />
              </template>
              <a-empty v-else :description="$t('docs.selectTable')" />
            </a-col>
          </a-row>
        </template>

        <a-empty v-else :description="$t('docs.empty')">
          <a-button type="primary" data-testid="docs-empty-generate" @click="onGenerate">
            {{ $t('docs.generate') }}
          </a-button>
        </a-empty>
      </a-spin>
    </a-space>

    <template v-if="revision?.status === 'draft'" #footer>
      <div class="drawer-footer">
        <a-popconfirm :title="$t('docs.publishConfirm')" @confirm="onPublish">
          <a-button type="primary" data-testid="docs-publish" :loading="publishing">
            {{ $t('docs.publish') }}
          </a-button>
        </a-popconfirm>
      </div>
    </template>
  </a-drawer>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import dayjs from 'dayjs'
import * as docsApi from '@/api/datasourceDocs'
import type { DatasourceDocRevision, DatasourceDocs, DocStatus, DocTableSummary } from '@/api/datasourceDocs'
import { errorMessage } from '@/utils/errorMessage'

const props = defineProps<{
  open: boolean
  sourceId: string
  sourceName: string
}>()
const emit = defineEmits<{ (event: 'update:open', value: boolean): void }>()

const { t } = useI18n()
const index = ref<DatasourceDocs | null>(null)
const revision = ref<DatasourceDocRevision | null>(null)
const selected = ref<DocTableSummary | null>(null)
const contentDraft = ref('')
const loading = ref(false)
const generating = ref(false)
const checking = ref(false)
const saving = ref(false)
const publishing = ref(false)
const useAi = ref(false)
let pollTimer: ReturnType<typeof setTimeout> | undefined

const editable = computed(() => revision.value?.status === 'draft')

function clearPoll() {
  if (pollTimer) {
    clearTimeout(pollTimer)
    pollTimer = undefined
  }
}

function formatTime(value: string | null | undefined) {
  return value ? dayjs(value).format('YYYY-MM-DD HH:mm') : '-'
}

function qualified(row: DocTableSummary) {
  return row.schema ? `${row.schema}.${row.table}` : row.table
}

function statusColor(status: DocStatus) {
  return (
    {
      generating: 'processing',
      draft: 'blue',
      published: 'green',
      archived: 'default',
      failed: 'red',
    }[status] ?? 'default'
  )
}

function rowKey(row: DocTableSummary) {
  return `${row.schema}.${row.table}`
}

function tableRow(record: DocTableSummary) {
  return {
    onClick: () => {
      void loadTable(record)
    },
  }
}

async function load() {
  if (!props.sourceId) return
  clearPoll()
  index.value = null
  revision.value = null
  selected.value = null
  contentDraft.value = ''
  loading.value = true
  try {
    const result = await docsApi.getDocs(props.sourceId)
    index.value = result
    const candidate =
      result.latest &&
      (result.latest.status === 'generating' ||
        result.latest.status === 'draft' ||
        result.latest.status === 'failed')
        ? result.latest
        : (result.published ?? result.latest)
    if (candidate) {
      await loadRevision(candidate.revision_id)
      if (candidate.status === 'generating') schedulePoll(candidate.revision_id)
    }
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    loading.value = false
  }
}

async function loadRevision(revisionId: string) {
  const result = await docsApi.getRevision(props.sourceId, revisionId)
  revision.value = result
  if (!result.tables.length) {
    selected.value = null
    contentDraft.value = ''
    return
  }
  const current = result.tables.find(
    (table) => selected.value?.schema === table.schema && selected.value?.table === table.table,
  )
  await loadTable(current ?? result.tables[0])
}

async function loadTable(row: DocTableSummary) {
  if (!revision.value) return
  selected.value = row
  contentDraft.value = ''
  try {
    const result = await docsApi.getTableDoc(
      props.sourceId,
      revision.value.revision_id,
      row.schema,
      row.table,
    )
    contentDraft.value = result.content_md
  } catch (e) {
    message.error(errorMessage(e))
  }
}

function schedulePoll(revisionId: string) {
  clearPoll()
  pollTimer = setTimeout(async () => {
    try {
      const result = await docsApi.getRevision(props.sourceId, revisionId)
      revision.value = result
      if (result.status === 'generating') {
        schedulePoll(revisionId)
        return
      }
      await load()
      message.success(t('docs.generated'))
    } catch (e) {
      message.error(errorMessage(e))
    }
  }, 1000)
}

async function onGenerate() {
  generating.value = true
  try {
    await docsApi.generateDocs(props.sourceId, { use_ai: useAi.value })
    message.success(t('docs.generationStarted'))
    await load()
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    generating.value = false
  }
}

async function onCheck() {
  checking.value = true
  try {
    const result = await docsApi.checkDocs(props.sourceId)
    if (index.value) index.value = { ...index.value, stale: result.stale }
    if (result.stale) message.warning(t('docs.checkStale'))
    else message.success(t('docs.checkFresh'))
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    checking.value = false
  }
}

async function onSave() {
  if (!revision.value || !selected.value) return
  saving.value = true
  try {
    await docsApi.updateTableDoc(
      props.sourceId,
      revision.value.revision_id,
      selected.value.schema,
      selected.value.table,
      contentDraft.value,
    )
    message.success(t('docs.saved'))
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    saving.value = false
  }
}

async function onPublish() {
  if (!revision.value) return
  publishing.value = true
  try {
    await docsApi.publishRevision(props.sourceId, revision.value.revision_id)
    message.success(t('docs.publishedDone'))
    await load()
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    publishing.value = false
  }
}

watch(
  () => props.open,
  (open) => {
    if (open) void load()
    else clearPoll()
  },
  { immediate: true },
)

onBeforeUnmount(clearPoll)
</script>

<style scoped>
.meta {
  color: var(--app-text-tertiary);
  font-size: 13px;
}

.qualified {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
}

.editor-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 8px;
}

.doc-editor {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 12px;
  line-height: 1.6;
}

.drawer-footer {
  display: flex;
  justify-content: flex-end;
}
</style>
