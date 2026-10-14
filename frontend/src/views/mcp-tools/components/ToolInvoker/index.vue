<template>
  <a-card :title="tool ? tool.name : $t('mcp.invoke')" size="small">
    <template v-if="tool">
      <p v-if="tool.description" class="desc">{{ tool.description }}</p>
      <a-form layout="vertical">
        <a-form-item
          v-for="(prop, key) in properties"
          :key="key"
          :label="String(key) + (isRequired(String(key)) ? ' *' : '')"
        >
          <a-input
            v-if="!prop.type || prop.type === 'string'"
            v-model:value="model[String(key)]"
            allow-clear
          />
          <a-input-number
            v-else-if="prop.type === 'number' || prop.type === 'integer'"
            v-model:value="model[String(key)]"
            style="width: 100%"
          />
          <a-switch v-else-if="prop.type === 'boolean'" v-model:checked="model[String(key)]" />
          <a-input v-else v-model:value="model[String(key)]" allow-clear />
          <div v-if="prop.description" class="hint">{{ prop.description }}</div>
        </a-form-item>
        <a-button type="primary" data-testid="mcp-invoke" :loading="loading" @click="onSubmit">{{
          $t('mcp.submit')
        }}</a-button>
      </a-form>
      <template v-if="result">
        <a-divider>{{ $t('mcp.result') }}</a-divider>
        <div class="meta">
          <a-tag v-if="result.truncated" color="orange">{{ $t('mcp.truncated') }}</a-tag>
          <span v-if="result.rows != null">{{ $t('mcp.rows') }}: {{ result.rows }}</span>
          <span v-if="result.duration_ms != null">{{ $t('mcp.duration') }}: {{ result.duration_ms }}ms</span>
        </div>
        <pre class="result" data-testid="mcp-result">{{ pretty }}</pre>
      </template>
    </template>
    <a-empty v-else :description="$t('mcp.noTools')" />
  </a-card>
</template>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { useMcpStore } from '@/stores/mcp'
import type { McpTool, JsonSchemaProperty, ToolCallResult } from '@/types/mcp'

const props = defineProps<{ tool: McpTool | null }>()
const emit = defineEmits<{ (e: 'called'): void }>()

const store = useMcpStore()
const loading = ref(false)
const result = ref<ToolCallResult | null>(null)
const model = reactive<Record<string, any>>({})

const properties = computed<Record<string, JsonSchemaProperty>>(
  () => props.tool?.input_schema?.properties ?? {},
)

const pretty = computed(() => (result.value ? JSON.stringify(result.value, null, 2) : ''))

function isRequired(key: string): boolean {
  return props.tool?.input_schema?.required?.includes(key) ?? false
}

watch(
  () => props.tool,
  (tool) => {
    result.value = null
    for (const k of Object.keys(model)) delete model[k]
    if (tool?.input_schema?.properties) {
      for (const [k, v] of Object.entries(tool.input_schema.properties)) {
        if (v.default !== undefined) model[k] = v.default
      }
    }
  },
  { immediate: true },
)

async function onSubmit() {
  if (!props.tool) return
  loading.value = true
  try {
    const args: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(model)) {
      if (v !== undefined && v !== null && v !== '') args[k] = v
    }
    result.value = await store.callTool(props.tool.name, args)
    emit('called')
  } finally {
    loading.value = false
  }
}
</script>

<style scoped>
.desc {
  color: rgb(0 0 0 / 65%);
}

.hint {
  font-size: 12px;
  color: rgb(0 0 0 / 45%);
}

.meta {
  display: flex;
  gap: 12px;
  align-items: center;
  margin-bottom: 8px;
}

.result {
  background: rgb(0 0 0 / 4%);
  border-radius: 4px;
  padding: 12px;
  max-height: 320px;
  overflow: auto;
  font-size: 12px;
}
</style>
