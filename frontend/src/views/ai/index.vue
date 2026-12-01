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
            </a-space>
          </template>

          <div class="messages" data-testid="ai-messages">
            <div v-for="(msg, i) in displayMessages" :key="i" :class="['msg', msg.role]">
              <div class="msg-role">{{ msg.role === 'user' ? $t('ai.you') : $t('ai.assistant') }}</div>
              <pre class="msg-content">{{ msg.content }}</pre>
            </div>
            <div v-if="pending" class="msg assistant">
              <div class="msg-role">{{ $t('ai.assistant') }}</div>
              <pre class="msg-content">{{ streaming || '…' }}</pre>
            </div>
            <div v-for="(tool, i) in toolEvents" :key="`tool-${i}`" class="tool-event">
              <a-tag :color="tool.status === 'ok' ? 'green' : tool.status === 'running' ? 'blue' : 'red'">
                {{ tool.tool }}
              </a-tag>
              <span>{{ tool.status }}</span>
            </div>
            <a-empty
              v-if="active && !displayMessages.length && !pending"
              :description="$t('ai.emptyConversation')"
            />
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
              :disabled="!active || !draft.trim()"
              @click="send"
            >
              {{ $t('ai.send') }}
            </a-button>
          </div>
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
        <span class="hint">{{ $t('ai.contextHint') }}</span>
      </a-space>
    </a-modal>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { message } from 'ant-design-vue'
import PageContainer from '@/layout/PageContainer.vue'
import * as aiApi from '@/api/ai'
import * as dsApi from '@/api/datasource'
import { errorMessage } from '@/utils/errorMessage'
import type { AiMessage, AiSessionDetail, AiSessionSummary } from '@/api/ai'

const sessions = ref<AiSessionSummary[]>([])
const activeId = ref('')
const active = ref<AiSessionDetail | null>(null)
const templates = ref<aiApi.AiPromptTemplate[]>([])
const templateId = ref<string | undefined>(undefined)
const useTools = ref(true)
const draft = ref('')
const pending = ref(false)
const streaming = ref('')
const streamError = ref('')
const toolEvents = ref<{ tool: string; status: string; call_index: number }[]>([])

const createOpen = ref(false)
const creating = ref(false)
const newTitle = ref('')
const newDatasourceIds = ref<string[]>([])
const datasourceOptions = ref<{ label: string; value: string }[]>([])

const displayMessages = computed<AiMessage[]>(() => active.value?.messages ?? [])
const templateOptions = computed(() =>
  templates.value.map((template) => ({
    label: template.builtin ? `${template.name} (builtin)` : template.name,
    value: template.id,
  })),
)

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

async function selectSession(id: string) {
  activeId.value = id
  streamError.value = ''
  toolEvents.value = []
  await refreshActive()
}

function openCreate() {
  newTitle.value = ''
  newDatasourceIds.value = []
  createOpen.value = true
  void loadDatasources()
}

async function createSession() {
  creating.value = true
  try {
    const created = await aiApi.createSession({
      title: newTitle.value.trim() || undefined,
      context: { datasource_ids: newDatasourceIds.value },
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

async function send() {
  const session = active.value
  const content = draft.value.trim()
  if (!session || !content || pending.value) return
  pending.value = true
  streamError.value = ''
  streaming.value = ''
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
      },
      {
        onDelta: (text) => {
          streaming.value += text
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
