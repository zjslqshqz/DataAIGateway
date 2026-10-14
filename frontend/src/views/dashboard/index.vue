<template>
  <PageContainer :title="$t('dashboard.title')">
    <a-row :gutter="16">
      <a-col :span="6">
        <a-card><a-statistic :title="$t('dashboard.totalDatasources')" :value="dsStore.total" /></a-card>
      </a-col>
      <a-col :span="6">
        <a-card><a-statistic :title="$t('dashboard.activeConnections')" :value="activeCount" /></a-card>
      </a-col>
      <a-col :span="6">
        <a-card><a-statistic :title="$t('dashboard.todayCalls')" :value="todayCalls" /></a-card>
      </a-col>
      <a-col :span="6">
        <a-card>
          <a-statistic :title="$t('dashboard.avgLatency')" :value="avgLatency" :suffix="$t('dashboard.ms')" />
        </a-card>
      </a-col>
    </a-row>

    <a-card :title="$t('dashboard.callsTrend')" class="mt-16">
      <a-spin :spinning="loading">
        <v-chart class="chart" :option="chartOption" autoresize />
      </a-spin>
    </a-card>

    <a-row :gutter="16" class="mt-16">
      <a-col :span="10">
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
      <a-col :span="14">
        <a-card :title="$t('dashboard.recentEvents')">
          <a-table :data-source="recent" row-key="id" :pagination="false" size="small">
            <a-table-column key="created_at" :title="$t('audit.time')" data-index="created_at" />
            <a-table-column key="tool_name" :title="$t('audit.toolName')" data-index="tool_name" />
            <a-table-column key="duration_ms" :title="$t('audit.duration')">
              <template #default="{ record }">{{ record.duration_ms }}ms</template>
            </a-table-column>
            <a-table-column key="status" :title="$t('audit.status')">
              <template #default="{ record }">
                <a-tag :color="auditStatusColor(record.status)">
                  {{ $t(auditStatusLabelKey(record.status)) }}
                </a-tag>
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
import { use } from 'echarts/core'
import { CanvasRenderer } from 'echarts/renderers'
import { LineChart } from 'echarts/charts'
import { GridComponent, TooltipComponent } from 'echarts/components'
import VChart from 'vue-echarts'
import PageContainer from '@/layout/PageContainer.vue'
import * as auditApi from '@/api/audit'
import { useDataSourceStore } from '@/stores/datasource'
import type { AuditLog } from '@/types/audit'
import { auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'

use([CanvasRenderer, LineChart, GridComponent, TooltipComponent])

const dsStore = useDataSourceStore()
const loading = ref(false)
const todayCalls = ref(0)
const avgLatency = ref(0)
const recent = ref<AuditLog[]>([])
const trend = ref<{ date: string; count: number }[]>([])

const activeCount = computed(() => dsStore.list.filter((d) => d.status === 'enabled').length)

const chartOption = computed(() => ({
  tooltip: { trigger: 'axis' },
  grid: { left: 40, right: 20, top: 20, bottom: 30 },
  xAxis: { type: 'category', data: trend.value.map((t) => t.date) },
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

function buildTrend(items: AuditLog[]): { date: string; count: number }[] {
  const days: { date: string; count: number }[] = []
  const idx = new Map<string, number>()
  for (let i = 6; i >= 0; i--) {
    const d = new Date()
    d.setDate(d.getDate() - i)
    const key = d.toISOString().slice(0, 10)
    idx.set(key, days.length)
    days.push({ date: key.slice(5), count: 0 })
  }
  for (const item of items) {
    const key = String(item.created_at).slice(0, 10)
    const i = idx.get(key)
    if (i != null) days[i].count += 1
  }
  return days
}

onMounted(async () => {
  loading.value = true
  try {
    await dsStore.fetchList({ page: 1, page_size: 100 })
    const now = new Date().toISOString()
    const today = await auditApi.query({ from: startOfToday(), to: now, page: 1, page_size: 1 })
    todayCalls.value = today.total
    const week = await auditApi.query({ from: isoDaysAgo(6), to: now, page: 1, page_size: 500 })
    recent.value = week.items.slice(0, 10)
    trend.value = buildTrend(week.items)
    avgLatency.value = week.items.length
      ? Math.round(week.items.reduce((a, l) => a + (l.duration_ms ?? 0), 0) / week.items.length)
      : 0
  } finally {
    loading.value = false
  }
})
</script>

<style scoped>
.mt-16 {
  margin-top: 16px;
}

.chart {
  height: 320px;
}
</style>
