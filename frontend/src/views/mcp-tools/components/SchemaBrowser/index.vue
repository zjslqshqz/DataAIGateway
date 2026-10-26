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
      <a-button size="small" :loading="loading" :disabled="!datasourceId" @click="loadSchemas">
        {{ $t('mcp.loadSchema') }}
      </a-button>
    </div>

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

    <template v-if="table">
      <a-divider>
        {{ table.schema ? `${table.schema}.` : '' }}{{ table.name }}
        <a-tag v-if="table.estimated_rows != null" class="estimate-tag">
          {{ $t('mcp.estimatedRows') }}: ~{{ table.estimated_rows }}
        </a-tag>
      </a-divider>

      <a-table
        size="small"
        :columns="columnDefs"
        :data-source="columnRows"
        :pagination="false"
        :scroll="{ x: 'max-content' }"
        data-testid="catalog-columns"
      >
        <template #bodyCell="{ column, record }">
          <template v-if="column.dataIndex === 'primary_key'">
            <a-tag v-if="record.primary_key" color="blue">PK</a-tag>
          </template>
          <template v-else-if="column.dataIndex === 'nullable'">
            {{ record.nullable ? $t('common.yes') : $t('common.no') }}
          </template>
          <template v-else>{{ record[String(column.dataIndex)] ?? '—' }}</template>
        </template>
      </a-table>

      <a-descriptions v-if="table.indexes?.length" size="small" :column="1" class="block">
        <a-descriptions-item :label="$t('mcp.indexes')">
          <div v-for="idx in table.indexes" :key="idx.name">
            <a-tag v-if="idx.unique" color="purple">UNIQUE</a-tag>
            {{ idx.name }} ({{ (idx.columns ?? []).join(', ') }})
          </div>
        </a-descriptions-item>
      </a-descriptions>

      <a-descriptions v-if="table.foreign_keys?.length" size="small" :column="1" class="block">
        <a-descriptions-item :label="$t('mcp.foreignKeys')">
          <div v-for="(fk, i) in table.foreign_keys" :key="i">
            {{ (fk.columns ?? []).join(', ') }} → {{ fk.referenced_table }}({{
              (fk.referenced_columns ?? []).join(', ')
            }})
          </div>
        </a-descriptions-item>
      </a-descriptions>

      <a-button size="small" class="block" :loading="sampling" @click="onSample">
        {{ $t('mcp.sample') }}
      </a-button>
      <a-table
        v-if="sampleCols.length"
        size="small"
        class="block"
        :columns="sampleColumns"
        :data-source="sampleData"
        :pagination="false"
        :scroll="{ x: 'max-content' }"
        data-testid="catalog-sample"
      />
    </template>
  </a-card>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import * as mcpApi from '@/api/mcp'
import type { CatalogTableSchema } from '@/types/mcp'
import type { TreeProps } from 'ant-design-vue/es/tree'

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

const props = defineProps<{ datasourceId?: string; schema?: string }>()

const loading = ref(false)
const searching = ref(false)
const sampling = ref(false)
const keyword = ref('')
const treeData = ref<TreeNode[]>([])
const searchResults = ref<SearchHit[]>([])
const table = ref<CatalogTableSchema | null>(null)
const sampleCols = ref<string[]>([])
const sampleRows = ref<unknown[]>([])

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
  sampleCols.value = []
  sampleRows.value = []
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

async function onSample() {
  if (!table.value) return
  sampling.value = true
  try {
    const data = await call('sample_data', {
      schema: table.value.schema ?? props.schema,
      table: table.value.name,
      limit: 5,
    })
    const obj = data as { columns?: unknown[]; rows?: unknown[] }
    sampleCols.value = Array.isArray(obj?.columns)
      ? (obj.columns as unknown[]).map((c) =>
          typeof c === 'string' ? c : String((c as { name?: unknown })?.name ?? c),
        )
      : []
    sampleRows.value = Array.isArray(obj?.rows) ? (obj.rows as unknown[]) : []
  } finally {
    sampling.value = false
  }
}

const columnDefs = computed(() => [
  { title: 'Name', dataIndex: 'name', key: 'name' },
  { title: 'Type', dataIndex: 'data_type', key: 'data_type' },
  { title: 'Nullable', dataIndex: 'nullable', key: 'nullable' },
  { title: 'Default', dataIndex: 'default', key: 'default' },
  { title: 'Comment', dataIndex: 'comment', key: 'comment' },
  { title: 'Key', dataIndex: 'primary_key', key: 'primary_key' },
])

const columnRows = computed(() => table.value?.columns ?? [])

const sampleColumns = computed(() =>
  sampleCols.value.map((name, i) => ({ title: name, dataIndex: `c${i}`, key: `c${i}` })),
)

const sampleData = computed(() =>
  sampleRows.value.map((r, i) => {
    const obj: Record<string, unknown> = { __key: i }
    sampleCols.value.forEach((_, ci) => {
      obj[`c${ci}`] = Array.isArray(r) ? r[ci] : (r as Record<string, unknown>)?.[sampleCols.value[ci]]
    })
    return obj
  }),
)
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

.block {
  margin-top: 12px;
}

.estimate-tag {
  margin-left: 8px;
}
</style>
