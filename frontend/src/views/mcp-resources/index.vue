<template>
  <PageContainer :title="$t('mcpResources.title')">
    <a-row :gutter="16">
      <a-col :xs="24" :md="10">
        <AsyncState
          :loading="store.loadingResources"
          :empty="!store.resources.length"
          :empty-text="$t('mcpResources.empty')"
        >
          <a-card :title="$t('mcpResources.items')" size="small">
            <div class="uri-list">
              <div
                v-for="r in store.resources"
                :key="r.uri"
                class="uri-item"
                data-testid="mcp-resource"
                :class="{ active: uri === r.uri }"
                @click="pick(r)"
              >
                <div class="uri-name">{{ r.name }}</div>
                <div class="uri-path">{{ r.uri }}</div>
                <div v-if="r.description" class="uri-desc">{{ r.description }}</div>
              </div>
            </div>
          </a-card>

          <a-card
            v-if="store.resourceTemplates.length"
            class="templates"
            :title="$t('mcpResources.templates')"
            size="small"
          >
            <div class="template-list">
              <div
                v-for="t in store.resourceTemplates"
                :key="t.uri"
                class="uri-item"
                data-testid="mcp-resource-template"
                :class="{ active: uri === t.uri }"
                @click="pick(t)"
              >
                <div class="uri-name">{{ t.name }}</div>
                <div class="uri-path">{{ t.uri }}</div>
                <div v-if="t.description" class="uri-desc">{{ t.description }}</div>
              </div>
            </div>
          </a-card>
        </AsyncState>
      </a-col>

      <a-col :xs="24" :md="14">
        <a-card :title="$t('mcpResources.read')" size="small">
          <a-input-group compact class="uri-form">
            <a-input
              v-model:value="uri"
              style="width: calc(100% - 104px)"
              :placeholder="$t('mcpResources.uriPlaceholder')"
              allow-clear
            />
            <a-button
              type="primary"
              :loading="reading"
              :disabled="!uri"
              data-testid="resource-read"
              @click="read"
            >
              {{ $t('mcpResources.readBtn') }}
            </a-button>
          </a-input-group>

          <template v-if="body">
            <a-divider />
            <div class="meta">
              <a-tag>{{ body.mime_type }}</a-tag>
              <span class="uri-echo">{{ body.uri }}</span>
            </div>
            <pre class="result" data-testid="resource-result">{{ body.text }}</pre>
          </template>
          <a-empty v-else-if="!reading" class="hint" :description="$t('mcpResources.readHint')" />
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import { useMcpStore } from '@/stores/mcp'
import type { ResourceBody, ResourceSpec } from '@/types/mcp'

const store = useMcpStore()
const uri = ref('')
const reading = ref(false)
const body = ref<ResourceBody | null>(null)

/** 选中一条资源即读取；资源模板的 URI 含占位符，仍会填入输入框供手动补全。 */
function pick(resource: ResourceSpec) {
  uri.value = resource.uri
  read()
}

async function read() {
  if (!uri.value) return
  reading.value = true
  body.value = null
  try {
    body.value = await store.readResource(uri.value)
  } finally {
    reading.value = false
  }
}

onMounted(() => {
  store.fetchResources().catch(() => {
    // 错误已由请求拦截器提示
  })
})
</script>

<style scoped>
.templates {
  margin-top: 16px;
}

.uri-list,
.template-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  overflow: auto;
}

.uri-list {
  max-height: min(45vh, 450px);
}

.template-list {
  max-height: min(32vh, 320px);
}

.uri-item {
  padding: 6px 8px;
  border-radius: 4px;
  cursor: pointer;
}

.uri-item:hover {
  background: var(--app-hover-bg);
}

.uri-item.active {
  background: var(--app-active-bg);
  font-weight: 600;
}

.uri-name {
  font-size: 13px;
}

.uri-path,
.uri-desc,
.uri-echo {
  font-size: 12px;
  color: var(--app-text-tertiary);
  word-break: break-all;
}

.uri-form {
  display: flex;
}

.meta {
  display: flex;
  gap: 8px;
  align-items: center;
  margin-bottom: 8px;
}

.result {
  background: var(--app-fill);
  border-radius: 4px;
  padding: 12px;
  max-height: 360px;
  overflow: auto;
  font-size: 12px;
  white-space: pre-wrap;
  word-break: break-all;
}

.hint {
  margin-top: 24px;
}
</style>
