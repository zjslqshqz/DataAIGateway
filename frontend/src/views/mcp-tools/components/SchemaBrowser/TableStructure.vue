<template>
  <div>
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
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import * as mcpApi from '@/api/mcp'
import type { CatalogTableSchema } from '@/types/mcp'

const props = defineProps<{
  table: CatalogTableSchema
  schema?: string
  datasourceId?: string
}>()

const sampling = ref(false)
const sampleCols = ref<string[]>([])
const sampleRows = ref<unknown[]>([])

function toolName(tool: string): string {
  return props.datasourceId ? `${props.datasourceId}_${tool}` : tool
}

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

async function onSample() {
  sampling.value = true
  try {
    const res = await mcpApi.callTool(toolName('sample_data'), {
      schema: props.table.schema ?? props.schema,
      table: props.table.name,
      limit: 5,
    })
    const data = unwrap(res) as { columns?: unknown[]; rows?: unknown[] }
    sampleCols.value = Array.isArray(data?.columns)
      ? (data.columns as unknown[]).map((c) =>
          typeof c === 'string' ? c : String((c as { name?: unknown })?.name ?? c),
        )
      : []
    sampleRows.value = Array.isArray(data?.rows) ? (data.rows as unknown[]) : []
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

const columnRows = computed(() => props.table.columns ?? [])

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
.block {
  margin-top: 12px;
}
</style>
