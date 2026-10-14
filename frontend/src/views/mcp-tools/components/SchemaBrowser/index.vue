<template>
  <a-card :title="$t('mcp.schemas')" size="small">
    <a-button
      size="small"
      type="primary"
      :loading="loading"
      :disabled="!datasourceId"
      @click="loadSchemas"
    >
      {{ $t('mcp.loadSchema') }}
    </a-button>
    <a-tree
      v-if="treeData.length"
      class="tree"
      :tree-data="treeData"
      :load-data="onLoadData"
      @select="onSelect"
    />
    <a-empty v-else :description="$t('mcp.noSchema')" />
    <template v-if="describeResult">
      <a-divider>{{ selectedTable }}</a-divider>
      <pre class="result">{{ describeResult }}</pre>
      <a-button size="small" :loading="sampling" @click="onSample">{{ $t('mcp.sample') }}</a-button>
      <pre v-if="sampleResult" class="result">{{ sampleResult }}</pre>
    </template>
  </a-card>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import * as mcpApi from '@/api/mcp'

interface TreeNode {
  title: string
  key: string
  isLeaf?: boolean
  children?: TreeNode[]
}

const props = defineProps<{ datasourceId?: string; schema?: string }>()

const loading = ref(false)
const sampling = ref(false)
const treeData = ref<TreeNode[]>([])
const describeResult = ref('')
const sampleResult = ref('')
const selectedTable = ref('')

function toolName(tool: string): string {
  return props.datasourceId ? `${props.datasourceId}_${tool}` : tool
}

function extract(payload: { content?: unknown }): unknown {
  const c = payload?.content
  if (typeof c === 'string') {
    try {
      return JSON.parse(c)
    } catch {
      return c
    }
  }
  return c ?? payload
}

async function loadSchemas() {
  loading.value = true
  try {
    const res = await mcpApi.callTool(toolName('list_schemas'), {})
    const schemas = extract(res as { content?: unknown }) as string[] | { schemas?: string[] }
    const list = Array.isArray(schemas) ? schemas : (schemas?.schemas ?? [])
    treeData.value = list.map((s) => ({ title: s, key: `schema:${s}`, isLeaf: false }))
  } finally {
    loading.value = false
  }
}

async function onLoadData(node: any): Promise<void> {
  const key = String(node.key ?? node.eventKey)
  if (!key.startsWith('schema:')) return
  const schema = key.slice('schema:'.length)
  const res = await mcpApi.callTool(toolName('list_tables'), { schema })
  const tables = extract(res as { content?: unknown }) as
    Array<string | { name: string }> | { tables?: Array<string | { name: string }> }
  const list = Array.isArray(tables) ? tables : (tables?.tables ?? [])
  node.dataRef.children = list.map((tb) => {
    const name = typeof tb === 'string' ? tb : tb.name
    return { title: name, key: `table:${schema}.${name}`, isLeaf: true }
  })
  treeData.value = [...treeData.value]
}

async function onSelect(keys: Array<string | number>) {
  const key = String(keys[0] ?? '')
  if (!key.startsWith('table:')) return
  const [schema, table] = key.slice('table:'.length).split('.')
  selectedTable.value = table
  sampleResult.value = ''
  const res = await mcpApi.callTool(toolName('describe_table'), { schema, table })
  describeResult.value = JSON.stringify(extract(res as { content?: unknown }), null, 2)
}

async function onSample() {
  if (!selectedTable.value) return
  sampling.value = true
  try {
    const res = await mcpApi.callTool(toolName('sample_data'), {
      schema: props.schema,
      table: selectedTable.value,
      limit: 5,
    })
    sampleResult.value = JSON.stringify(extract(res as { content?: unknown }), null, 2)
  } finally {
    sampling.value = false
  }
}
</script>

<style scoped>
.tree {
  margin-top: 12px;
}

.result {
  background: rgb(0 0 0 / 4%);
  border-radius: 4px;
  padding: 12px;
  max-height: 240px;
  overflow: auto;
  font-size: 12px;
}
</style>
