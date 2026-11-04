<template>
  <PageContainer :title="$t('mcpPrompts.title')">
    <a-row :gutter="16">
      <a-col :xs="24" :md="10">
        <AsyncState
          :loading="store.loadingPrompts"
          :empty="!store.prompts.length"
          :empty-text="$t('mcpPrompts.empty')"
        >
          <a-card :title="$t('mcpPrompts.list')" size="small">
            <div class="prompt-list">
              <div
                v-for="p in store.prompts"
                :key="p.name"
                class="prompt-item"
                data-testid="mcp-prompt"
                :class="{ active: selected?.name === p.name }"
                @click="selected = p"
              >
                <div class="prompt-name">{{ p.name }}</div>
                <div v-if="p.description" class="prompt-desc">{{ p.description }}</div>
              </div>
            </div>
          </a-card>
        </AsyncState>
      </a-col>

      <a-col :xs="24" :md="14">
        <a-card :title="selected ? selected.name : $t('mcpPrompts.render')" size="small">
          <template v-if="selected">
            <p v-if="selected.description" class="desc">{{ selected.description }}</p>
            <a-form layout="vertical">
              <a-form-item
                v-for="arg in selected.arguments"
                :key="arg.name"
                :label="arg.name + (arg.required ? ' *' : '')"
              >
                <a-input v-model:value="model[arg.name]" allow-clear />
                <div v-if="arg.description" class="hint">{{ arg.description }}</div>
              </a-form-item>
              <a-button type="primary" :loading="rendering" data-testid="prompt-render" @click="render">
                {{ $t('mcpPrompts.renderBtn') }}
              </a-button>
            </a-form>

            <template v-if="body">
              <a-divider>{{ $t('mcpPrompts.result') }}</a-divider>
              <div v-for="(m, i) in body.messages" :key="i" class="message">
                <a-tag :color="m.role === 'assistant' ? 'green' : 'blue'">{{ m.role }}</a-tag>
                <pre class="result" data-testid="prompt-result">{{ m.text }}</pre>
              </div>
            </template>
          </template>
          <a-empty v-else :description="$t('mcpPrompts.selectHint')" />
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { onMounted, reactive, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import { useMcpStore } from '@/stores/mcp'
import type { PromptBody, PromptSpec } from '@/types/mcp'

const { t } = useI18n()
const store = useMcpStore()
const selected = ref<PromptSpec | null>(null)
const model = reactive<Record<string, string>>({})
const rendering = ref(false)
const body = ref<PromptBody | null>(null)

watch(selected, () => {
  body.value = null
  for (const key of Object.keys(model)) delete model[key]
})

async function render() {
  if (!selected.value) return
  const missing = selected.value.arguments.find((arg) => arg.required && !model[arg.name])
  if (missing) {
    message.warning(t('mcpPrompts.argRequired', { name: missing.name }))
    return
  }
  rendering.value = true
  try {
    const args: Record<string, unknown> = {}
    for (const [key, value] of Object.entries(model)) {
      if (value !== '' && value != null) args[key] = value
    }
    body.value = await store.renderPrompt(selected.value.name, args)
  } finally {
    rendering.value = false
  }
}

onMounted(async () => {
  await store.fetchPrompts().catch(() => {
    // 错误已由请求拦截器提示
  })
  if (store.prompts.length) selected.value = store.prompts[0]
})
</script>

<style scoped>
.prompt-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.prompt-item {
  padding: 6px 8px;
  border-radius: 4px;
  cursor: pointer;
}

.prompt-item:hover {
  background: var(--app-hover-bg);
}

.prompt-item.active {
  background: var(--app-active-bg);
  font-weight: 600;
}

.prompt-name {
  font-size: 13px;
}

.prompt-desc,
.desc {
  font-size: 12px;
  color: var(--app-text-secondary);
}

.hint {
  font-size: 12px;
  color: var(--app-text-tertiary);
}

.message {
  margin-bottom: 12px;
}

.result {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 12px;
  max-height: 360px;
  overflow: auto;
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
</style>
