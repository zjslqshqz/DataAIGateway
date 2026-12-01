<template>
  <PageContainer :title="$t('menu.aiAssistant')">
    <a-row :gutter="16">
      <a-col :xs="24" :md="8">
        <a-card :bordered="false" class="surface-card" size="small">
          <template #title>{{ $t('ai.sessions') }}</template>
          <template #extra>
            <a-button size="small" data-testid="ai-new-session" @click="openCreate">
              {{ $t('ai.newSession') }}
            </a-button>
          </template>
          <a-list
            :data-source="sessions"
            size="small"
            data-testid="ai-session-list"
            :locale="{ emptyText: $t('ai.noSessions') }"
          >
            <template #renderItem="{ item }">
              <a-list-item
                :class="{ active: item.id === activeId }"
                class="session-item"
                @click="selectSession(item.id)"
              >
                <div class="session-row">
                  <span class="session-title">{{ item.title || $t('ai.untitled') }}</span>
                  <a-popconfirm
                    :title="$t('ai.deleteConfirm')"
                    :ok-text="$t('common.delete')"
                    :cancel-text="$t('common.cancel')"
                    @confirm="removeSession(item)"
                  >
                    <a-button type="text" size="small" danger data-testid="ai-session-delete" @click.stop>
                      {{ $t('common.delete') }}
                    </a-button>
                  </a-popconfirm>
                </div>
              </a-list-item>
            </template>
          </a-list>
        </a-card>
      </a-col>

      <a-col :xs="24" :md="16">
        <a-card :bordered="false" class="surface-card">
          <template #title>
            {{ active ? active.title || $t('ai.untitled') : $t('ai.selectOrCreate') }}
          </template>
          <template #extra>
            <a-space>
              <template v-if="active">
                <a-select
                  v-model:value="templateId"
                  :options="templateOptions"
                  size="small"
                  style="width: 180px"
                  allow-clear
                  data-testid="ai-template-select"
                  :placeholder="$t('ai.promptTemplate')"
                />
                <a-checkbox v-model:checked="useTools" data-testid="ai-use-tools">
                  {{ $t('ai.useTools') }}
                </a-checkbox>
                <a-checkbox v-model:checked="allowWriteTools" data-testid="ai-allow-write-tools">
                  {{ $t('ai.allowWriteTools') }}
                </a-checkbox>
              </template>
              <a-button size="small" data-testid="ai-manage-templates" @click="openTemplates">
                {{ $t('ai.manageTemplates') }}
              </a-button>
            </a-space>
          </template>

          <template v-if="active">
            <div class="messages" data-testid="ai-messages">
              <a-alert
                v-if="staleIds.length"
                type="warning"
                show-icon
                :message="$t('ai.contextStale', { ids: staleIds.join(', ') })"
                data-testid="ai-context-stale"
              />
              <div v-if="contextTags.length" class="context-tags">
                <a-tag
                  v-for="tag in contextTags"
                  :key="tag"
                  :color="staleIds.includes(tag) ? 'red' : undefined"
                >
                  {{ tag }}
                </a-tag>
              </div>
              <div v-for="(msg, i) in displayMessages" :key="i" :class="['msg', msg.role]">
                <div class="msg-role">{{ msg.role === 'user' ? $t('ai.you') : $t('ai.assistant') }}</div>
                <pre class="msg-content">{{ msg.content }}</pre>
              </div>
              <div v-if="pending" class="msg assistant">
                <div class="msg-role">{{ $t('ai.assistant') }}</div>
                <pre class="msg-content">{{ streaming || '…' }}</pre>
              </div>
              <div v-if="reasoningText" class="msg reasoning" data-testid="ai-reasoning">
                <details>
                  <summary>{{ $t('ai.reasoning') }}</summary>
                  <pre class="msg-content">{{ reasoningText }}</pre>
                </details>
              </div>
              <div v-for="(tool, i) in toolEvents" :key="`tool-${i}`" class="tool-event">
                <a-tag :color="tool.status === 'ok' ? 'green' : tool.status === 'running' ? 'blue' : 'red'">
                  {{ tool.tool }}
                </a-tag>
                <span>{{ tool.status }}</span>
              </div>
              <a-empty v-if="!displayMessages.length && !pending" :description="$t('ai.emptyConversation')" />
            </div>

            <a-alert
              v-if="streamError"
              type="error"
              show-icon
              class="error-box"
              :message="streamError"
              data-testid="ai-stream-error"
            />

            <a-textarea
              v-model:value="draft"
              :rows="3"
              :placeholder="$t('ai.inputPlaceholder')"
              data-testid="ai-input"
            />
            <div class="actions">
              <span class="hint">{{ $t('ai.sendHint') }}</span>
              <a-button
                type="primary"
                data-testid="ai-send"
                :loading="pending"
                :disabled="!draft.trim()"
                @click="send"
              >
                {{ $t('ai.send') }}
              </a-button>
            </div>
          </template>

          <a-empty
            v-else
            class="session-empty"
            data-testid="ai-no-session"
            :description="$t('ai.selectOrCreate')"
          >
            <a-button type="primary" data-testid="ai-empty-new-session" @click="openCreate">
              {{ $t('ai.newSession') }}
            </a-button>
          </a-empty>
        </a-card>
      </a-col>
    </a-row>

    <a-modal
      v-model:open="createOpen"
      :title="$t('ai.newSession')"
      :confirm-loading="creating"
      :ok-text="$t('common.create')"
      :cancel-text="$t('common.cancel')"
      @ok="createSession"
    >
      <a-space direction="vertical" style="width: 100%" :size="12">
        <a-input
          v-model:value="newTitle"
          data-testid="ai-new-title"
          :placeholder="$t('ai.titlePlaceholder')"
        />
        <a-select
          v-model:value="newDatasourceIds"
          mode="multiple"
          :options="datasourceOptions"
          style="width: 100%"
          data-testid="ai-new-datasources"
          :placeholder="$t('ai.pickDatasources')"
        />
        <a-select
          v-model:value="newTableKeys"
          mode="multiple"
          :options="tableOptions"
          :loading="tableLoading"
          style="width: 100%"
          data-testid="ai-new-tables"
          :placeholder="$t('ai.pickTables')"
        />
        <span class="hint">{{ $t('ai.contextHint') }}</span>
      </a-space>
    </a-modal>

    <a-drawer v-model:open="tplOpen" :title="$t('ai.templates')" width="520">
      <div class="tpl-bar">
        <a-button size="small" data-testid="ai-template-new" @click="editTemplate(null)">
          {{ $t('ai.newTemplate') }}
        </a-button>
      </div>
      <a-list
        :data-source="templates"
        size="small"
        data-testid="ai-template-list"
        :locale="{ emptyText: $t('ai.noTemplates') }"
      >
        <template #renderItem="{ item }">
          <a-list-item>
            <div class="tpl-row">
              <span>
                {{ item.name }}
                <a-tag v-if="item.builtin">{{ $t('ai.builtin') }}</a-tag>
              </span>
              <a-space>
                <a-button
                  size="small"
                  :disabled="item.builtin"
                  data-testid="ai-template-edit"
                  @click="editTemplate(item)"
                >
                  {{ $t('common.edit') }}
                </a-button>
                <a-popconfirm
                  v-if="!item.builtin"
                  :title="$t('ai.deleteConfirm')"
                  :ok-text="$t('common.delete')"
                  :cancel-text="$t('common.cancel')"
                  @confirm="removeTemplate(item)"
                >
                  <a-button size="small" danger>{{ $t('common.delete') }}</a-button>
                </a-popconfirm>
              </a-space>
            </div>
          </a-list-item>
        </template>
      </a-list>
    </a-drawer>

    <a-modal
      v-model:open="tplEditOpen"
      :title="tplEditingId ? $t('ai.editTemplate') : $t('ai.newTemplate')"
      :confirm-loading="tplSaving"
      @ok="saveTemplate"
    >
      <a-space direction="vertical" style="width: 100%" :size="12">
        <a-input
          v-model:value="tplName"
          data-testid="ai-template-name"
          :placeholder="$t('ai.templateName')"
        />
        <a-textarea
          v-model:value="tplPrompt"
          :rows="8"
          data-testid="ai-template-prompt"
          :placeholder="$t('ai.systemPrompt')"
        />
      </a-space>
    </a-modal>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { Modal, message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import * as aiApi from '@/api/ai'
import * as dsApi from '@/api/datasource'
import { errorMessage } from '@/utils/errorMessage'
import type { AiMessage, AiPromptTemplate, AiSessionDetail, AiSessionSummary } from '@/api/ai'

const { t } = useI18n()

const sessions = ref<AiSessionSummary[]>([])
const activeId = ref('')
const active = ref<AiSessionDetail | null>(null)
const templates = ref<aiApi.AiPromptTemplate[]>([])
const templateId = ref<string | undefined>(undefined)
const useTools = ref(true)
const allowWriteTools = ref(false)
const draft = ref('')
const pending = ref(false)
const streaming = ref('')
const reasoningText = ref('')
const streamError = ref('')
const toolEvents = ref<{ tool: string; status: string; call_index: number }[]>([])

const createOpen = ref(false)
const creating = ref(false)
const newTitle = ref('')
const newDatasourceIds = ref<string[]>([])
const newTableKeys = ref<string[]>([])
const datasourceOptions = ref<{ label: string; value: string }[]>([])
const tableOptions = ref<{ label: string; value: string }[]>([])
const tableLoading = ref(false)
const tableCache = new Set<string>()

const tplOpen = ref(false)
const tplEditOpen = ref(false)
const tplEditingId = ref('')
const tplName = ref('')
const tplPrompt = ref('')
const tplSaving = ref(false)

const displayMessages = computed<AiMessage[]>(() => active.value?.messages ?? [])
const templateOptions = computed(() =>
  templates.value.map((template) => ({
    label: template.builtin ? `${template.name} (builtin)` : template.name,
    value: template.id,
  })),
)
const staleIds = ref<string[]>([])
const contextTags = computed(() => {
  const context = active.value?.context
  if (!context) return []
  const tags: string[] = [...(context.datasource_ids ?? [])]
  for (const table of context.tables ?? []) tags.push(`${table.schema}.${table.table}`)
  return tags.slice(0, 8)
})

async function loadSessions() {
  try {
    const result = await aiApi.listSessions()
    sessions.value = result.items
  } catch (e) {
    message.error(errorMessage(e))
  }
}

async function loadTemplates() {
  try {
    templates.value = (await aiApi.listTemplates()).items
  } catch {
    templates.value = []
  }
}

async function loadDatasources() {
  try {
    const result = await dsApi.list({ page: 1, page_size: 100 })
    datasourceOptions.value = result.items
      .filter((item) => item.status === 'enabled')
      .map((item) => ({ label: `${item.name} (${item.id})`, value: item.id }))
  } catch {
    datasourceOptions.value = []
  }
}

async function refreshActive() {
  if (!activeId.value) {
    active.value = null
    return
  }
  try {
    active.value = await aiApi.getSession(activeId.value)
  } catch (e) {
    message.error(errorMessage(e))
    active.value = null
  }
}

async function checkStaleContext() {
  staleIds.value = []
  const ids = active.value?.context.datasource_ids ?? []
  if (!ids.length) return
  const checks = await Promise.allSettled(ids.map((dsId) => dsApi.getDetail(dsId)))
  staleIds.value = ids.filter((_, index) => checks[index].status === 'rejected')
}

async function selectSession(id: string) {
  activeId.value = id
  streamError.value = ''
  reasoningText.value = ''
  toolEvents.value = []
  await refreshActive()
  await checkStaleContext()
}

async function loadTablesFor(ids: string[]) {
  tableLoading.value = true
  try {
    for (const id of ids) {
      if (tableCache.has(id)) continue
      tableCache.add(id)
      try {
        const catalog = await dsApi.getTables(id)
        for (const table of catalog.tables) {
          tableOptions.value.push({
            label: `${id} · ${table.schema}.${table.name}`,
            value: `${id}::${table.schema}::${table.name}`,
          })
        }
      } catch {
        /* a source without metadata simply contributes no table options */
      }
    }
  } finally {
    tableLoading.value = false
  }
}

watch(newDatasourceIds, (ids) => {
  newTableKeys.value = newTableKeys.value.filter((key) => ids.includes(key.split('::')[0]))
  void loadTablesFor(ids)
})

function openCreate() {
  newTitle.value = ''
  newDatasourceIds.value = []
  newTableKeys.value = []
  createOpen.value = true
  void loadDatasources()
}

function openTemplates() {
  tplOpen.value = true
  void loadTemplates()
}

function editTemplate(item: AiPromptTemplate | null) {
  tplEditingId.value = item?.id ?? ''
  tplName.value = item?.name ?? ''
  tplPrompt.value = item?.system_prompt ?? ''
  tplEditOpen.value = true
}

async function saveTemplate() {
  const name = tplName.value.trim()
  const prompt = tplPrompt.value.trim()
  if (!name || !prompt) {
    message.warning(t('ai.templateRequired'))
    return
  }
  tplSaving.value = true
  try {
    if (tplEditingId.value) {
      await aiApi.updateTemplate(tplEditingId.value, { name, system_prompt: prompt })
    } else {
      await aiApi.createTemplate({ name, system_prompt: prompt })
    }
    tplEditOpen.value = false
    await loadTemplates()
    message.success(t('ai.templateSaved'))
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    tplSaving.value = false
  }
}

async function removeTemplate(item: AiPromptTemplate) {
  try {
    await aiApi.deleteTemplate(item.id)
    await loadTemplates()
    if (templateId.value === item.id) templateId.value = undefined
  } catch (e) {
    message.error(errorMessage(e))
  }
}

async function createSession() {
  creating.value = true
  try {
    const tables = newTableKeys.value.map((key) => {
      const [, schema, table] = key.split('::')
      return { schema, table }
    })
    const created = await aiApi.createSession({
      title: newTitle.value.trim() || undefined,
      context: { datasource_ids: newDatasourceIds.value, tables },
    })
    createOpen.value = false
    await loadSessions()
    await selectSession(created.id)
  } catch (e) {
    message.error(errorMessage(e))
  } finally {
    creating.value = false
  }
}

async function removeSession(item: AiSessionSummary) {
  try {
    await aiApi.deleteSession(item.id)
    if (activeId.value === item.id) {
      activeId.value = ''
      active.value = null
    }
    await loadSessions()
  } catch (e) {
    message.error(errorMessage(e))
  }
}

function upsertToolEvent(payload: {
  call_index: number
  tool?: string
  status?: string
  error?: string | null
}) {
  const existing = toolEvents.value.find((tool) => tool.call_index === payload.call_index)
  if (existing) {
    if (payload.status) existing.status = payload.status
    if (payload.error) existing.status = payload.error
  } else {
    toolEvents.value.push({
      tool: payload.tool ?? 'tool',
      status: payload.status ?? 'running',
      call_index: payload.call_index,
    })
  }
}

/** §57.5.1: the write tool is never sent without an explicit danger confirm. */
function confirmWrite(): Promise<boolean> {
  return new Promise((resolve) => {
    Modal.confirm({
      title: t('ai.writeConfirmTitle'),
      content: t('ai.writeConfirmBody'),
      okText: t('ai.writeConfirmOk'),
      cancelText: t('common.cancel'),
      okButtonProps: { danger: true },
      onOk: () => resolve(true),
      onCancel: () => resolve(false),
    })
  })
}

async function send() {
  const session = active.value
  const content = draft.value.trim()
  if (!session || !content || pending.value) return
  if (allowWriteTools.value && !(await confirmWrite())) return
  pending.value = true
  streamError.value = ''
  streaming.value = ''
  reasoningText.value = ''
  toolEvents.value = []
  draft.value = ''
  active.value = {
    ...session,
    messages: [
      ...session.messages,
      { seq: session.messages.length + 1, role: 'user', content, created_at: new Date().toISOString() },
    ],
  }
  try {
    await aiApi.streamMessage(
      session.id,
      {
        content,
        prompt_template_id: templateId.value || undefined,
        use_tools: useTools.value,
        approve_write_tools: allowWriteTools.value || undefined,
      },
      {
        onDelta: (text) => {
          streaming.value += text
        },
        onReasoning: (text) => {
          reasoningText.value += text
        },
        onToolCall: (payload) => upsertToolEvent({ ...payload, status: 'running' }),
        onToolResult: (payload) => upsertToolEvent({ ...payload }),
        onError: (payload) => {
          streamError.value = payload.message || payload.code
        },
        onDone: () => undefined,
      },
    )
  } catch (e) {
    streamError.value = errorMessage(e)
  } finally {
    pending.value = false
    streaming.value = ''
    await refreshActive()
    await loadSessions()
  }
}

onMounted(() => {
  void loadSessions()
  void loadTemplates()
})
</script>

<style scoped>
.session-item {
  cursor: pointer;
}

.session-item.active {
  background: var(--app-fill, rgb(0 0 0 / 4%));
}

.session-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  width: 100%;
  gap: 8px;
}

.context-tags {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.tpl-bar {
  margin-bottom: 12px;
}

.tpl-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  width: 100%;
  gap: 8px;
}

.session-title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.messages {
  display: flex;
  flex-direction: column;
  gap: 12px;
  max-height: 520px;
  overflow: auto;
  padding: 8px 4px;
  margin-bottom: 12px;
}

.session-empty {
  padding: 48px 0;
}

.msg {
  border-radius: 8px;
  padding: 8px 12px;
  background: var(--app-fill, rgb(0 0 0 / 4%));
}

.msg.user {
  background: var(--app-primary-soft, rgb(22 119 255 / 8%));
}

.msg-role {
  font-size: 12px;
  color: var(--app-text-secondary);
  margin-bottom: 4px;
}

.msg-content {
  margin: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  font-family: inherit;
}

.tool-event {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12px;
  color: var(--app-text-secondary);
}

.error-box {
  margin-bottom: 12px;
}

.actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 12px;
  margin-top: 8px;
}

.hint {
  color: var(--app-text-tertiary, rgb(0 0 0 / 45%));
  font-size: 12px;
}
</style>
