<template>
  <PageContainer :title="$t('mcpDebug.title')">
    <a-row :gutter="16">
      <a-col :xs="24" :lg="12">
        <a-card :title="$t('mcpDebug.templates')" size="small">
          <AsyncState :empty="!templates.length" :empty-text="$t('mcpDebug.noTemplates')">
            <a-table
              size="small"
              row-key="id"
              :columns="templateColumns"
              :data-source="templates"
              :pagination="false"
              data-testid="debug-templates"
            >
              <template #bodyCell="{ column, record }">
                <template v-if="column.dataIndex === 'actions'">
                  <a-space>
                    <a-button size="small" @click="replay(record.tool, record.args)">
                      {{ $t('mcpDebug.open') }}
                    </a-button>
                    <a-popconfirm
                      :title="$t('mcpDebug.deleteTemplateConfirm', { name: record.name })"
                      :ok-text="$t('common.confirm')"
                      :cancel-text="$t('common.cancel')"
                      @confirm="onDeleteTemplate(record as { id: string })"
                    >
                      <a-button size="small" danger>{{ $t('common.delete') }}</a-button>
                    </a-popconfirm>
                  </a-space>
                </template>
                <template v-else-if="column.dataIndex === 'args'">
                  <code class="args">{{ JSON.stringify(record.args) }}</code>
                </template>
              </template>
            </a-table>
          </AsyncState>
        </a-card>

        <a-card :title="$t('mcpDebug.replay')" size="small" class="block">
          <a-button size="small" :loading="auditStore.loading" @click="loadAudit">
            {{ $t('common.refresh') }}
          </a-button>
          <AsyncState :loading="auditStore.loading" :empty="!auditStore.list.length">
            <a-table
              size="small"
              class="block"
              row-key="id"
              :columns="auditColumns"
              :data-source="auditStore.list.slice(0, 8)"
              :pagination="false"
              data-testid="debug-audit"
            >
              <template #bodyCell="{ column, record }">
                <template v-if="column.dataIndex === 'actions'">
                  <a-button size="small" @click="replay(record.tool_name, record.params)">
                    {{ $t('mcpDebug.replayBtn') }}
                  </a-button>
                </template>
              </template>
            </a-table>
          </AsyncState>
        </a-card>
      </a-col>

      <a-col :xs="24" :lg="12">
        <a-card :title="$t('mcpDebug.snippet')" size="small">
          <a-radio-group v-model:value="transport" button-style="solid" class="block">
            <a-radio-button value="http">HTTP</a-radio-button>
            <a-radio-button value="stdio">stdio</a-radio-button>
          </a-radio-group>

          <a-form-item :label="$t('mcpDebug.host')" class="block">
            <a-input v-model:value="host" style="max-width: 260px" data-testid="debug-host" />
          </a-form-item>

          <a-alert
            type="warning"
            show-icon
            class="block"
            :message="$t('mcpDebug.protoTitle')"
            data-testid="debug-proto-warning"
          >
            <template #description>
              <div>{{ $t('mcpDebug.protoNotice') }}</div>
            </template>
          </a-alert>

          <div class="snippet-bar">
            <a-button size="small" @click="onCopySnippet">
              {{ snippetCopied ? $t('mcp.copied') : $t('mcp.copy') }}
            </a-button>
          </div>
          <pre class="snippet" data-testid="debug-snippet">{{ snippet }}</pre>
        </a-card>

        <a-card :title="$t('mcpDebug.skillTitle')" size="small" class="block">
          <a-alert
            type="info"
            show-icon
            class="block"
            :message="$t('mcpDebug.skillHint')"
            data-testid="debug-skill-hint"
          />
          <div class="snippet-bar">
            <a-space>
              <a-button size="small" data-testid="debug-skill-copy" @click="onCopySkill">
                {{ skillCopied ? $t('mcp.copied') : $t('mcp.copy') }}
              </a-button>
              <a-button size="small" type="link" @click="skillOpen = true">
                {{ $t('mcpDebug.skillOpen') }}
              </a-button>
              <a-button size="small" data-testid="debug-skill-download" @click="downloadSkill">
                {{ $t('mcpDebug.skillDownload') }}
              </a-button>
            </a-space>
          </div>
        </a-card>
      </a-col>
    </a-row>

    <a-modal v-model:open="skillOpen" :title="$t('mcpDebug.skillTitle')" :footer="null" width="760px">
      <div class="snippet-bar">
        <a-button size="small" @click="onCopySkill">
          {{ skillCopied ? $t('mcp.copied') : $t('mcp.copy') }}
        </a-button>
      </div>
      <pre class="result" data-testid="debug-skill-full">{{ skill }}</pre>
    </a-modal>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import { useAuditStore } from '@/stores/audit'
import { listTemplates, removeTemplate, type ToolTemplate } from '@/utils/toolTemplates'
import skillTemplate from '@/assets/mcp-skill.md?raw'

const { t } = useI18n()
const router = useRouter()
const auditStore = useAuditStore()

const templates = ref<ToolTemplate[]>([])
const transport = ref<'http' | 'stdio'>('http')
// 默认取当前页面 origin（含端口），部署后无需手改：单镜像形态下 nginx 已把
// /mcp 反代到 3001，独立部署同理由入口反代。用户仍可手动覆盖。
const host = ref(window.location.host)
const snippetCopied = ref(false)
const skillCopied = ref(false)
const skillOpen = ref(false)

const templateColumns = [
  { title: t('mcpDebug.tplName'), dataIndex: 'name', key: 'name' },
  { title: t('mcpDebug.tplTool'), dataIndex: 'tool', key: 'tool' },
  { title: t('mcpDebug.tplArgs'), dataIndex: 'args', key: 'args' },
  { title: '', dataIndex: 'actions', key: 'actions' },
]

const auditColumns = [
  { title: t('audit.toolName'), dataIndex: 'tool_name', key: 'tool_name' },
  { title: t('audit.status'), dataIndex: 'status', key: 'status' },
  { title: '', dataIndex: 'actions', key: 'actions' },
]

const snippet = computed(() => (transport.value === 'http' ? httpSnippet() : stdioSnippet()))

/** Agent Skill（SKILL.md）：地址跟随上方 MCP 地址，其余内容为静态模板。 */
const skill = computed(() => skillTemplate.replaceAll('__MCP_URL__', httpUrl()))

function httpUrl(): string {
  // 协议跟随页面（https 部署不能生成 http 地址）；host 取自输入框，可手动覆盖。
  // 结尾必须带 `/`：入口反代常把 /mcp 301 到 /mcp/，而 MCP 客户端对 POST 重定向
  // 跟随不一致（Qoder 不跟随），带斜杠可避免多一跳。
  const target = host.value.trim().replace(/\/+$/, '')
  return `${window.location.protocol}//${target}/mcp/`
}

function httpSnippet(): string {
  return JSON.stringify(
    {
      mcpServers: {
        dataaigateway: {
          url: httpUrl(),
          headers: {
            Authorization: 'Bearer <JWT>',
            'Mcp-Method': '<method>',
          },
        },
      },
    },
    null,
    2,
  )
}

function stdioSnippet(): string {
  // §6.1 / f1：发行版只有 platform-server（HTTP/SSE）与 platform-cli，
  // `serve_stdio` 仅以库形式提供——片段里必须写清，不能给出一个不存在的入口。
  return JSON.stringify(
    {
      mcpServers: {
        dataaigateway: {
          command: '<需自行嵌入 platform_gateway::serve_stdio；发行版未提供 stdio 入口>',
          args: [],
          env: { PLATFORM_TOKEN: '<JWT>' },
        },
      },
    },
    null,
    2,
  )
}

function refreshTemplates() {
  templates.value = listTemplates()
}

/** 删模板即时生效（本地 localStorage）：补二次确认防误删（FE3）。 */
function onDeleteTemplate(record: Pick<ToolTemplate, 'id'>) {
  removeTemplate(record.id)
  refreshTemplates()
}

/** 回放到调用面板：带上工具名与参数，由 mcp-tools 预填。 */
function replay(tool: string, args: unknown) {
  const query: Record<string, string> = { tool }
  if (args && typeof args === 'object') query.args = JSON.stringify(args)
  router.push({ path: '/mcp-tools', query })
}

async function loadAudit() {
  await auditStore.fetchList({ page: 1, page_size: 20 }).catch(() => {
    /* 错误已由拦截器提示 */
  })
}

async function onCopySnippet() {
  try {
    await navigator.clipboard.writeText(snippet.value)
    snippetCopied.value = true
    setTimeout(() => (snippetCopied.value = false), 1500)
  } catch {
    message.error(t('mcp.copyFailed'))
  }
}

/** 下载当前 Skill 文本为 ai_data_skill.md（内容与复制一致，含运行时填好的地址）。 */
function downloadSkill() {
  const blob = new Blob([skill.value], { type: 'text/markdown;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = 'ai_data_skill.md'
  document.body.appendChild(link)
  link.click()
  link.remove()
  setTimeout(() => URL.revokeObjectURL(url), 0)
}

async function onCopySkill() {
  try {
    await navigator.clipboard.writeText(skill.value)
    skillCopied.value = true
    setTimeout(() => (skillCopied.value = false), 1500)
  } catch {
    message.error(t('mcp.copyFailed'))
  }
}

onMounted(() => {
  refreshTemplates()
  loadAudit()
})
</script>

<style scoped>
.block {
  margin-top: 12px;
}

.snippet-bar {
  margin-top: 12px;
}

.snippet {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 12px;
  font-size: 12px;
  overflow: auto;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.args {
  font-size: 12px;
  word-break: break-all;
}
</style>
