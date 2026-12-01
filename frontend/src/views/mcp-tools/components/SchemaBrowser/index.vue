<template>
  <a-card :title="$t('mcp.schemas')" size="small">
    <div class="search-bar">
      <a-input
        v-model:value="keyword"
        :placeholder="$t('mcp.searchPlaceholder')"
        allow-clear
        data-testid="catalog-search"
        @press-enter="onSearch"
      />
      <a-button size="small" :loading="searching" :disabled="!datasourceId" @click="onSearch">
        {{ $t('common.search') }}
      </a-button>
      <a-button
        size="small"
        :loading="loading"
        :disabled="!datasourceId"
        data-testid="catalog-load"
        @click="loadSchemas"
      >
        {{ $t('mcp.loadSchema') }}
      </a-button>
    </div>

    <div class="browser-scroll" data-testid="schema-tree-scroll" :style="scrollStyle">
      <template v-if="searchResults.length">
        <a-divider>{{ $t('mcp.searchResults') }}</a-divider>
        <div
          v-for="(hit, i) in searchResults"
          :key="i"
          class="hit"
          data-testid="catalog-hit"
          role="button"
          tabindex="0"
          @click="openTable(hit.schema ?? undefined, hit.table)"
          @keydown.enter.prevent="openTable(hit.schema ?? undefined, hit.table)"
          @keydown.space.prevent="openTable(hit.schema ?? undefined, hit.table)"
        >
          <span class="hit-table">{{ hit.schema ? `${hit.schema}.` : '' }}{{ hit.table }}</span>
          <a-tag v-if="hit.column" size="small">{{ hit.column }}</a-tag>
        </div>
      </template>

      <a-tree
        v-if="treeData.length"
        class="tree"
        :tree-data="treeData"
        :load-data="onLoadData"
        @select="onSelect"
      />
      <a-empty v-else :description="$t('mcp.noSchema')" />
    </div>

    <template v-if="table && !tableModal">
      <a-divider>
        {{ qualifiedName }}
        <a-tag v-if="table.estimated_rows != null" class="estimate-tag">
          {{ $t('mcp.estimatedRows') }}: ~{{ table.estimated_rows }}
        </a-tag>
      </a-divider>
      <TableStructure :table="table" :schema="schema" :datasource-id="datasourceId" />
    </template>

    <a-modal
      v-if="tableModal && table"
      :open="true"
      :footer="null"
      width="760"
      :body-style="{ maxHeight: '60vh', overflow: 'auto' }"
      @cancel="table = null"
    >
      <template #title>
        <span>{{ qualifiedName }}</span>
        <a-tag v-if="table.estimated_rows != null" class="estimate-tag">
          {{ $t('mcp.estimatedRows') }}: ~{{ table.estimated_rows }}
        </a-tag>
      </template>
      <div data-testid="catalog-table-modal">
        <TableStructure :table="table" :schema="schema" :datasource-id="datasourceId" />
      </div>
    </a-modal>
  </a-card>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import * as mcpApi from '@/api/mcp'
import type { CatalogTableSchema } from '@/types/mcp'
import type { TreeProps } from 'ant-design-vue/es/tree'
import TableStructure from './TableStructure.vue'

interface TreeNode {
  title: string
  key: string
  isLeaf?: boolean
  children?: TreeNode[]
}

interface SearchHit {
  schema?: string | null
  table: string
  column?: string | null
}

const props = defineProps<{
  datasourceId?: string
  schema?: string
  /** 表结构改为弹窗展示（SQL 编辑器窄列使用）；默认仍在卡片内展开。 */
  tableModal?: boolean
  /** 树/搜索结果区域的最大高度，超出时内部滚动；不传则不限制。 */
  treeMaxHeight?: string | number
}>()

const loading = ref(false)
const searching = ref(false)
const keyword = ref('')
const treeData = ref<TreeNode[]>([])
const searchResults = ref<SearchHit[]>([])
const table = ref<CatalogTableSchema | null>(null)

const qualifiedName = computed(() => {
  const current = table.value
  if (!current) return ''
  return current.schema ? `${current.schema}.${current.name}` : current.name
})

const scrollStyle = computed(() => {
  if (props.treeMaxHeight == null || props.treeMaxHeight === '') return undefined
  const maxHeight = typeof props.treeMaxHeight === 'number' ? `${props.treeMaxHeight}px` : props.treeMaxHeight
  return { maxHeight, overflow: 'auto' }
})

watch(
  () => props.datasourceId,
  () => {
    table.value = null
    searchResults.value = []
    keyword.value = ''
  },
)

function toolName(tool: string): string {
  return props.datasourceId ? `${props.datasourceId}_${tool}` : tool
}

/** 工具结果可能是裸对象，也可能裹在 `content` 里（字符串或对象）。 */
function unwrap(payload: unknown): unknown {
  const c = (payload as { content?: unknown } | null)?.content
  let value: unknown = c ?? payload
  if (typeof value === 'string') {
    try {
      value = JSON.parse(value)
    } catch {
      /* 原样返回 */
    }
  }
  return value
}

async function call(base: string, args: Record<string, unknown>): Promise<unknown> {
  const res = await mcpApi.callTool(toolName(base), args)
  return unwrap(res)
}

async function loadSchemas() {
  loading.value = true
  try {
    const data = await call('list_schemas', {})
    const list = Array.isArray(data) ? data : ((data as { schemas?: string[] })?.schemas ?? [])
    treeData.value = (list as string[]).map((s) => ({ title: s, key: `schema:${s}`, isLeaf: false }))
  } finally {
    loading.value = false
  }
}

type LoadDataFn = NonNullable<TreeProps['loadData']>

const onLoadData: LoadDataFn = async (node) => {
  const key = String(node.key ?? node.eventKey)
  if (!key.startsWith('schema:')) return
  const schema = key.slice('schema:'.length)
  const data = await call('list_tables', { schema })
  const list = Array.isArray(data) ? data : ((data as { tables?: unknown[] })?.tables ?? [])
  const target = node.dataRef as TreeNode | undefined
  if (!target) return
  target.children = (list as Array<string | { name: string }>).map((tb) => {
    const name = typeof tb === 'string' ? tb : tb.name
    return { title: name, key: `table:${schema}.${name}`, isLeaf: true }
  })
  treeData.value = [...treeData.value]
}

async function onSelect(keys: Array<string | number>) {
  const key = String(keys[0] ?? '')
  if (!key.startsWith('table:')) return
  const [schema, name] = key.slice('table:'.length).split('.')
  await openTable(schema, name)
}

async function openTable(schema: string | undefined, name: string) {
  const data = await call('describe_table', { schema, table: name })
  table.value = data as CatalogTableSchema
}

async function onSearch() {
  if (!keyword.value.trim()) {
    searchResults.value = []
    return
  }
  searching.value = true
  try {
    const data = await call('search_schema', { keyword: keyword.value.trim() })
    searchResults.value = Array.isArray(data) ? (data as SearchHit[]) : []
  } finally {
    searching.value = false
  }
}
</script>

<style scoped>
.search-bar {
  display: flex;
  gap: 8px;
}

.tree {
  margin-top: 12px;
}

.hit {
  display: flex;
  gap: 8px;
  align-items: center;
  padding: 4px 8px;
  border-radius: 4px;
  cursor: pointer;
}

.hit:hover {
  background: var(--app-hover-bg);
}

.hit:focus-visible {
  outline: 2px solid var(--app-focus-ring);
  outline-offset: 2px;
}

.hit-table {
  font-size: 13px;
}

.estimate-tag {
  margin-left: 8px;
}
</style>
