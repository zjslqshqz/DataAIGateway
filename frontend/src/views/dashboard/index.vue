<template>
  <PageContainer :title="$t('dashboard.title')">
    <a-alert v-if="error" class="mb-16" type="error" show-icon :message="error || $t('dashboard.loadFailed')">
      <template #action>
        <a-button size="small" @click="load">{{ $t('common.retry') }}</a-button>
      </template>
    </a-alert>
    <a-row :gutter="[16, 16]">
      <a-col :xs="24" :sm="12" :md="6">
        <a-card><a-statistic :title="$t('dashboard.totalDatasources')" :value="dsStore.total" /></a-card>
      </a-col>
      <a-col :xs="24" :sm="12" :md="6">
        <a-card><a-statistic :title="$t('dashboard.activeConnections')" :value="activeCount" /></a-card>
      </a-col>
      <a-col :xs="24" :sm="12" :md="6">
        <a-card><a-statistic :title="$t('dashboard.todayCalls')" :value="todayCalls" /></a-card>
      </a-col>
      <a-col :xs="24" :sm="12" :md="6">
        <a-card>
          <a-statistic :title="$t('dashboard.avgLatency')" :value="avgLatency" :suffix="$t('common.ms')" />
        </a-card>
      </a-col>
    </a-row>

    <a-card :title="$t('dashboard.callsTrend')" class="mt-16">
      <template #extra>
        <a-radio-group v-model:value="rangeDays" size="small" button-style="solid" @change="load">
          <a-radio-button :value="7">{{ $t('dashboard.days7') }}</a-radio-button>
          <a-radio-button :value="30">{{ $t('dashboard.days30') }}</a-radio-button>
        </a-radio-group>
      </template>
      <AsyncState :loading="loading" skeleton>
        <a-empty v-if="!error && !hasTrendData" :description="$t('dashboard.emptyHint')">
          <a-space>
            <a-button type="primary" @click="router.push('/datasource')">
              {{ $t('dashboard.gotoDatasource') }}
            </a-button>
            <a-button @click="router.push('/mcp-tools')">{{ $t('dashboard.gotoInvoke') }}</a-button>
          </a-space>
        </a-empty>
        <v-chart v-else-if="!error" class="chart" :option="chartOption" autoresize @click="onChartClick" />
      </AsyncState>
    </a-card>

    <a-card :title="$t('dashboard.usageTopTools')" class="mt-16">
      <a-table
        :data-source="topTools"
        row-key="name"
        :pagination="false"
        size="small"
        :locale="{ emptyText: $t('dashboard.usageEmpty') }"
      >
        <a-table-column key="name" :title="$t('dashboard.usageTool')" data-index="name" />
        <a-table-column key="calls" :title="$t('dashboard.usageCalls')" data-index="calls" />
      </a-table>
    </a-card>

    <a-row :gutter="[16, 16]" class="mt-16">
      <a-col :xs="24" :md="10">
        <a-card :title="$t('dashboard.healthList')">
          <a-empty v-if="!dsStore.list.length" :description="$t('dashboard.noDatasources')" />
          <a-list v-else :data-source="dsStore.list" size="small">
            <template #renderItem="{ item }">
              <a-list-item>
                <span>{{ item.name }}</span>
                <a-badge
                  :status="item.status === 'enabled' ? 'success' : 'default'"
                  :text="item.status === 'enabled' ? $t('common.enabled') : $t('common.disabled')"
                />
              </a-list-item>
            </template>
          </a-list>
        </a-card>
      </a-col>
      <a-col :xs="24" :md="14">
        <a-card :title="$t('dashboard.recentEvents')">
          <a-table
            :data-source="recent"
            row-key="id"
            :pagination="false"
            size="small"
            :locale="{ emptyText: $t('dashboard.noEvents') }"
          >
            <a-table-column key="created_at" :title="$t('audit.time')" data-index="created_at" />
            <a-table-column key="tool_name" :title="$t('audit.toolName')" data-index="tool_name" />
            <a-table-column key="duration_ms" :title="$t('audit.duration')">
              <template #default="{ record }">{{ record.duration_ms }} {{ $t('common.ms') }}</template>
            </a-table-column>
            <a-table-column key="status" :title="$t('audit.status')">
              <template #default="{ record }">
                <StatusTag
                  :color="auditStatusColor(record.status)"
                  :label="$t(auditStatusLabelKey(record.status))"
                />
              </template>
            </a-table-column>
          </a-table>
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { use } from 'echarts/core'
import { CanvasRenderer } from 'echarts/renderers'
import { LineChart } from 'echarts/charts'
import { GridComponent, TooltipComponent } from 'echarts/components'
import VChart from 'vue-echarts'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import StatusTag from '@/components/StatusTag.vue'
import * as auditApi from '@/api/audit'
import * as usageApi from '@/api/usage'
import { useDataSourceStore } from '@/stores/datasource'
import { errorMessage } from '@/utils/errorMessage'
import type { AuditLog } from '@/types/audit'
import { auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'
import type { UsageBucket } from '@/api/usage'

use([CanvasRenderer, LineChart, GridComponent, TooltipComponent])

const dsStore = useDataSourceStore()
const router = useRouter()
const loading = ref(false)
const error = ref('')
const todayCalls = ref(0)
const avgLatency = ref(0)
const recent = ref<AuditLog[]>([])
const trend = ref<{ date: string; count: number }[]>([])
/** §24：本租户按工具聚合的调用量。 */
const topTools = ref<UsageBucket[]>([])
/** 趋势图时间范围（天）；下钻按点击数跳审计。 */
const rangeDays = ref(7)

const activeCount = computed(() => dsStore.list.filter((d) => d.status === 'enabled').length)
/** 趋势范围内是否有点击数据；无则展示空态引导。 */
const hasTrendData = computed(() => trend.value.some((t) => t.count > 0))

const chartOption = computed(() => ({
  tooltip: { trigger: 'axis' },
  grid: { left: 40, right: 20, top: 20, bottom: 30 },
  xAxis: {
    type: 'category',
    data: trend.value.map((t) => t.date),
    axisLabel: { formatter: (value: string) => value.slice(5) },
  },
  yAxis: { type: 'value' },
  series: [
    { name: 'calls', type: 'line', smooth: true, data: trend.value.map((t) => t.count), areaStyle: {} },
  ],
}))

function isoDaysAgo(days: number): string {
  const d = new Date()
  d.setDate(d.getDate() - days)
  d.setHours(0, 0, 0, 0)
  return d.toISOString()
}

function startOfToday(): string {
  const d = new Date()
  d.setHours(0, 0, 0, 0)
  return d.toISOString()
}

function buildTrend(items: AuditLog[], days: number): { date: string; count: number }[] {
  const buckets: { date: string; count: number }[] = []
  const idx = new Map<string, number>()
  for (let i = days - 1; i >= 0; i--) {
    const d = new Date()
    d.setDate(d.getDate() - i)
    const key = d.toISOString().slice(0, 10)
    idx.set(key, buckets.length)
    buckets.push({ date: key, count: 0 })
  }
  for (const item of items) {
    const key = String(item.created_at).slice(0, 10)
    const i = idx.get(key)
    if (i != null) buckets[i].count += 1
  }
  return buckets
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    await dsStore.fetchList({ page: 1, page_size: 100 })
    const now = new Date().toISOString()
    const today = await auditApi.query({ from: startOfToday(), to: now, page: 1, page_size: 1 })
    todayCalls.value = today.total
    const span = await auditApi.query({
      from: isoDaysAgo(rangeDays.value - 1),
      to: now,
      page: 1,
      page_size: 500,
    })
    recent.value = span.items.slice(0, 10)
    trend.value = buildTrend(span.items, rangeDays.value)
    const usage = await usageApi.get(rangeDays.value)
    topTools.value = usage.by_tool
    avgLatency.value = span.items.length
      ? Math.round(span.items.reduce((a, l) => a + (l.duration_ms ?? 0), 0) / span.items.length)
      : 0
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

/** 下钻：点趋势图某一天 → 审计页按当天过滤。 */
function onChartClick(params: { name?: string }) {
  if (!params?.name) return
  const from = new Date(`${params.name}T00:00:00`).toISOString()
  const to = new Date(`${params.name}T23:59:59.999`).toISOString()
  router.push({ path: '/audit', query: { from, to } })
}

onMounted(load)
</script>

<style scoped>
.mt-16 {
  margin-top: 16px;
}

.mb-16 {
  margin-bottom: 16px;
}

.chart {
  height: 320px;
}
</style>
