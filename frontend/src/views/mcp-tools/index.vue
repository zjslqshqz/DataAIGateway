<template>
  <PageContainer :title="$t('mcp.tools')">
    <a-row :gutter="16">
      <a-col :xs="24" :md="8">
        <a-card :bordered="false" class="surface-card">
          <AsyncState
            :loading="store.loading"
            :empty="!store.tools.length"
            :empty-text="$t('mcp.noTools')"
            skeleton
          >
            <a-collapse v-model:active-key="activeGroups" class="tool-groups">
              <a-collapse-panel v-for="g in groups" :key="g.key" :header="`${g.key} (${g.tools.length})`">
                <div
                  v-for="tool in g.tools"
                  :key="tool.name"
                  class="tool-item"
                  data-testid="mcp-tool"
                  role="button"
                  tabindex="0"
                  :aria-pressed="selected?.name === tool.name"
                  :class="{ active: selected?.name === tool.name }"
                  @click="selected = tool"
                  @keydown.enter.prevent="selected = tool"
                  @keydown.space.prevent="selected = tool"
                >
                  <span>{{ tool.name }}</span>
                  <!-- §20.7 #3：写工具危险标记，避免误当作只读工具调用 -->
                  <a-tag v-if="isWriteTool(tool.name)" color="red" class="danger-tag">
                    {{ $t('mcp.writeToolBadge') }}
                  </a-tag>
                </div>
              </a-collapse-panel>
            </a-collapse>
          </AsyncState>
        </a-card>

        <SchemaBrowser
          class="schema-browser"
          :datasource-id="selectedGroup"
          table-modal
          tree-max-height="420px"
        />
      </a-col>

      <a-col :xs="24" :md="16">
        <ToolInvoker :tool="selected" :prefill="prefill" @called="onCalled" />
        <a-card :bordered="false" class="surface-card history-card">
          <a-divider>{{ $t('mcp.history') }}</a-divider>
          <AsyncState :empty="!store.callHistory.length" :empty-text="$t('mcp.historyEmpty')">
            <a-timeline>
              <a-timeline-item v-for="h in store.callHistory" :key="h.id" :color="h.error ? 'red' : 'green'">
                <b>{{ h.tool }}</b>
                <div class="time">{{ formatTime(h.at) }}</div>
              </a-timeline-item>
            </a-timeline>
          </AsyncState>
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { formatDateTime } from '@/utils/date'
import { computed, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import ToolInvoker from './components/ToolInvoker/index.vue'
import SchemaBrowser from './components/SchemaBrowser/index.vue'
import { useMcpStore } from '@/stores/mcp'
import type { McpTool } from '@/types/mcp'
import { datasourceOf, isWriteTool } from '@/utils/mcpTools'

const route = useRoute()
const store = useMcpStore()
const selected = ref<McpTool | null>(null)
const activeGroups = ref<string[]>([])
/** 审计回放 / 模板复现时预填的参数。 */
const prefill = ref<Record<string, unknown> | null>(null)

interface Group {
  key: string
  tools: McpTool[]
}

// 工具名由后端拼成 `<数据源ID>_<基础工具名>`；列表接口不回传 datasource_id，
// 故按基础工具名后缀反解所属数据源（见 utils/mcpTools.ts）。
function groupOf(tool: McpTool): string {
  return datasourceOf(tool.name) ?? 'default'
}

const groups = computed<Group[]>(() => {
  const map = new Map<string, McpTool[]>()
  for (const tool of store.tools) {
    const key = groupOf(tool)
    if (!map.has(key)) map.set(key, [])
    map.get(key)!.push(tool)
  }
  return [...map.entries()].map(([key, tools]) => ({ key, tools }))
})

const selectedGroup = computed(() => (selected.value ? datasourceOf(selected.value.name) : undefined))

function formatTime(at: number): string {
  return formatDateTime(new Date(at).toISOString())
}

function onCalled() {
  // 调用历史由 store 维护
}

onMounted(async () => {
  await store.fetchTools()

  // 审计回放 / 模板复现：?tool=<限定名>&args=<JSON>
  const replayTool = typeof route.query.tool === 'string' ? route.query.tool : ''
  if (replayTool) {
    const found = store.tools.find((t) => t.name === replayTool)
    if (found) {
      const key = groupOf(found)
      activeGroups.value = [key]
      prefill.value = parseArgs(route.query.args)
      selected.value = found
      return
    }
  }

  if (groups.value.length) {
    activeGroups.value = [groups.value[0].key]
    selected.value = groups.value[0].tools[0] ?? null
  }
})

function parseArgs(raw: unknown): Record<string, unknown> | null {
  if (typeof raw !== 'string' || !raw) return null
  try {
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null
  } catch {
    return null
  }
}
</script>

<style scoped>
.tool-item {
  padding: 6px 8px;
  border-radius: 4px;
  cursor: pointer;
}

.tool-item:hover {
  background: var(--app-hover-bg);
}

.tool-item:focus-visible {
  outline: 2px solid var(--app-focus-ring);
  outline-offset: 2px;
}

.tool-item.active {
  background: var(--app-active-bg);
  font-weight: 600;
}

.schema-browser,
.history-card {
  margin-top: 16px;
}

.tool-groups {
  max-height: min(50vh, 500px);
  overflow: auto;
}

.time {
  font-size: 12px;
  color: var(--app-text-tertiary);
}

.danger-tag {
  margin-left: 6px;
}
</style>
