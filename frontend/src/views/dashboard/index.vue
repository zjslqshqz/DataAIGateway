<template>
  <PageContainer :title="$t('dashboard.title')">
    <a-alert v-if="error" class="mb-16" type="error" show-icon :message="error || $t('dashboard.loadFailed')">
      <template #action>
        <a-button size="small" @click="load">{{ $t('common.retry') }}</a-button>
      </template>
    </a-alert>
    <a-row :gutter="[16, 16]">
      <a-col v-for="kpi in kpis" :key="kpi.key" :xs="24" :sm="12" :md="6">
        <a-card :bordered="false" class="stat-card">
          <div class="stat-row">
            <span class="stat-icon" aria-hidden="true">
              <component :is="kpi.icon" />
            </span>
            <a-statistic :title="kpi.title" :value="kpi.value" :suffix="kpi.suffix" />
          </div>
        </a-card>
      </a-col>
    </a-row>

    <a-row :gutter="[16, 16]" class="mt-16">
      <a-col :xs="24" :lg="16">
        <a-card :title="$t('dashboard.callsTrend')">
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
            <v-chart
              v-else-if="!error"
              class="chart"
              :option="chartOption"
              autoresize
              @click="onChartClick"
            />
          </AsyncState>
        </a-card>
      </a-col>
      <a-col :xs="24" :lg="8">
        <a-card :title="$t('dashboard.usageTopTools')">
          <a-table
            :data-source="topTools.slice(0, 5)"
            row-key="name"
            :pagination="false"
            size="small"
            :locale="{ emptyText: $t('dashboard.usageEmpty') }"
          >
            <a-table-column key="name" :title="$t('dashboard.usageTool')" data-index="name" />
            <a-table-column key="calls" :title="$t('dashboard.usageCalls')" data-index="calls" />
          </a-table>
        </a-card>
      </a-col>
    </a-row>

    <a-row :gutter="[16, 16]" class="mt-16">
      <a-col :xs="24" :md="10">
        <a-card :title="$t('dashboard.healthList')">
          <a-empty v-if="!dsStore.list.length" :description="$t('dashboard.noDatasources')" />
          <a-list v-else :data-source="dsStore.list" size="small" class="health-list">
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
            :data-source="recent.slice(0, 5)"
            row-key="id"
            :pagination="false"
            size="small"
            :locale="{ emptyText: $t('dashboard.noEvents') }"
          >
            <a-table-column key="created_at" :title="$t('audit.time')">
              <template #default="{ record }">{{ formatDateTime(record.created_at) }}</template>
            </a-table-column>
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
import { formatDateTime, todayInZone, zonedDayEndIso, zonedDayStartIso } from '@/utils/date'
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { ApiOutlined, BarChartOutlined, ClockCircleOutlined, DatabaseOutlined } from '@ant-design/icons-vue'
import { use } from 'echarts/core'
import { CanvasRenderer } from 'echarts/renderers'
import { LineChart } from 'echarts/charts'
import { GridComponent, TooltipComponent } from 'echarts/components'
import VChart from 'vue-echarts'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import StatusTag from '@/components/StatusTag.vue'
import * as auditApi from '@/api/audit'
import * as dashboardApi from '@/api/dashboard'
import * as usageApi from '@/api/usage'
import { useDataSourceStore } from '@/stores/datasource'
import { errorMessage } from '@/utils/errorMessage'
import type { AuditLog } from '@/types/audit'
import { auditStatusColor, auditStatusLabelKey } from '@/utils/auditStatus'
import type { UsageBucket } from '@/api/usage'

use([CanvasRenderer, LineChart, GridComponent, TooltipComponent])

const dsStore = useDataSourceStore()
const router = useRouter()
const { t } = useI18n()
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

/** KPI 卡片：图标 + 统计值，保持四张卡等高、数字等宽（base.css 的 tabular-nums）。 */
const kpis = computed(() => [
  {
    key: 'datasources',
    icon: DatabaseOutlined,
    title: t('dashboard.totalDatasources'),
    value: dsStore.total,
  },
  {
    key: 'connections',
    icon: ApiOutlined,
    title: t('dashboard.activeConnections'),
    value: activeCount.value,
  },
  {
    key: 'calls',
    icon: BarChartOutlined,
    title: t('dashboard.todayCalls'),
    value: todayCalls.value,
  },
  {
    key: 'latency',
    icon: ClockCircleOutlined,
    title: t('dashboard.avgLatency'),
    value: avgLatency.value,
    suffix: t('common.ms'),
  },
])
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

/** 配置时区下 N 天前的 00:00（UTC ISO），供审计筛选。 */
function isoDaysAgo(days: number): string {
  const [year, month, day] = todayInZone().split('-').map(Number)
  const base = new Date(Date.UTC(year, month - 1, day - days))
  return zonedDayStartIso(base.toISOString().slice(0, 10))
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    await dsStore.fetchList({ page: 1, page_size: 100 })
    const now = new Date().toISOString()
    // §33：统计口径由服务端聚合（此前只在浏览器里对最近 ≤500 条现算，超出就少算）。
    const [stats, span, usage] = await Promise.all([
      dashboardApi.summary(rangeDays.value),
      auditApi.query({
        from: isoDaysAgo(rangeDays.value - 1),
        to: now,
        page: 1,
        page_size: 10,
      }),
      usageApi.get(rangeDays.value),
    ])
    todayCalls.value = stats.today_calls
    avgLatency.value = stats.avg_duration_ms
    trend.value = stats.by_day.map((day) => ({ date: day.date, count: day.calls }))
    recent.value = span.items
    topTools.value = usage.by_tool
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

/** 下钻：点趋势图某一天 → 审计页按当天过滤。 */
function onChartClick(params: { name?: string }) {
  if (!params?.name) return
  const from = zonedDayStartIso(params.name)
  const to = zonedDayEndIso(params.name)
  router.push({ path: '/audit', query: { from, to } })
}

onMounted(load)
</script>

<style scoped>
.stat-card {
  height: 100%;
  border-radius: var(--app-radius-lg);
  box-shadow: var(--app-shadow-sm);
}

.stat-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.stat-icon {
  flex: 0 0 auto;
  width: 38px;
  height: 38px;
  display: grid;
  place-items: center;
  border-radius: 10px;
  background: var(--app-accent-bg);
  color: var(--app-accent);
  font-size: 18px;
}

.mt-16 {
  margin-top: 16px;
}

.mb-16 {
  margin-bottom: 16px;
}

.chart {
  height: 260px;
}

.health-list {
  max-height: 200px;
  overflow-y: auto;
}
</style>
