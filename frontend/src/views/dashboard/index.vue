<template>
  <PageContainer :title="$t('dashboard.title')">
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
          <a-statistic :title="$t('dashboard.avgLatency')" :value="avgLatency" :suffix="$t('dashboard.ms')" />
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
        <v-chart class="chart" :option="chartOption" autoresize @click="onChartClick" />
      </AsyncState>
    </a-card>

    <a-row :gutter="[16, 16]" class="mt-16">
      <a-col :xs="24" :md="10">
        <a-card :title="$t('dashboard.healthList')">
          <a-list :data-source="dsStore.list" size="small">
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
          <a-table :data-source="recent" row-key="id" :pagination="false" size="small">
            <a-table-column key="created_at" :title="$t('audit.time')" data-index="created_at" />
            <a-table-column key="tool_name" :title="$t('audit.toolName')" data-index="tool_name" />
            <a-table-column key="duration_ms" :title="$t('audit.duration')">
              <template #default="{ record }">{{ record.duration_ms }}ms</template>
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
import { useDataSourceStore } from '@/stores/datasource'
import type { AuditLog } from '@/types/audit'
import { auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'

use([CanvasRenderer, LineChart, GridComponent, TooltipComponent])

const dsStore = useDataSourceStore()
const router = useRouter()
const loading = ref(false)
const todayCalls = ref(0)
const avgLatency = ref(0)
const recent = ref<AuditLog[]>([])
const trend = ref<{ date: string; count: number }[]>([])
/** 趋势图时间范围（天）；下钻按点击数跳审计。 */
const rangeDays = ref(7)

const activeCount = computed(() => dsStore.list.filter((d) => d.status === 'enabled').length)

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
    avgLatency.value = span.items.length
      ? Math.round(span.items.reduce((a, l) => a + (l.duration_ms ?? 0), 0) / span.items.length)
      : 0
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

.chart {
  height: 320px;
}
</style>
