<template>
  <PageContainer :title="$t('mcp.tools')">
    <a-row :gutter="16">
      <a-col :span="8">
        <a-spin :spinning="store.loading">
          <a-empty v-if="!store.tools.length" :description="$t('mcp.noTools')" />
          <a-collapse v-else v-model:active-key="activeGroups">
            <a-collapse-panel v-for="g in groups" :key="g.key" :header="`${g.key} (${g.tools.length})`">
              <div
                v-for="tool in g.tools"
                :key="tool.name"
                class="tool-item"
                :class="{ active: selected?.name === tool.name }"
                @click="selected = tool"
              >
                {{ tool.name }}
              </div>
            </a-collapse-panel>
          </a-collapse>
        </a-spin>

        <SchemaBrowser class="schema-browser" :datasource-id="selectedGroup" />
      </a-col>

      <a-col :span="16">
        <ToolInvoker :tool="selected" @called="onCalled" />
        <a-divider>{{ $t('mcp.history') }}</a-divider>
        <a-timeline v-if="store.callHistory.length">
          <a-timeline-item
            v-for="h in store.callHistory"
            :key="h.id"
            :color="h.error ? 'red' : 'green'"
          >
            <b>{{ h.tool }}</b>
            <div class="time">{{ formatTime(h.at) }}</div>
          </a-timeline-item>
        </a-timeline>
        <a-empty v-else :description="$t('mcp.historyEmpty')" />
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import PageContainer from '@/layout/PageContainer.vue'
import ToolInvoker from './components/ToolInvoker/index.vue'
import SchemaBrowser from './components/SchemaBrowser/index.vue'
import { useMcpStore } from '@/stores/mcp'
import type { McpTool } from '@/types/mcp'

const store = useMcpStore()
const selected = ref<McpTool | null>(null)
const activeGroups = ref<string[]>([])

interface Group {
  key: string
  tools: McpTool[]
}

function groupOf(tool: McpTool): string {
  return tool.datasource_id || 'default'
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

const selectedGroup = computed(() => (selected.value ? groupOf(selected.value) : undefined))

function formatTime(at: number): string {
  return new Date(at).toLocaleString()
}

function onCalled() {
  // 调用历史由 store 维护
}

onMounted(async () => {
  await store.fetchTools()
  if (groups.value.length) {
    activeGroups.value = [groups.value[0].key]
    selected.value = groups.value[0].tools[0] ?? null
  }
})
</script>

<style scoped>
.tool-item {
  padding: 6px 8px;
  border-radius: 4px;
  cursor: pointer;
}
.tool-item:hover {
  background: rgba(22, 119, 255, 0.08);
}
.tool-item.active {
  background: rgba(22, 119, 255, 0.16);
  font-weight: 600;
}
.schema-browser {
  margin-top: 16px;
}
.time {
  font-size: 12px;
  color: rgba(0, 0, 0, 0.45);
}
</style>
