<template>
  <PageContainer :title="$t('usage.title')">
    <a-row :gutter="[16, 16]">
      <a-col :xs="24" :sm="8">
        <a-card :bordered="false" class="stat-card">
          <a-statistic :title="$t('usage.total')" :value="summary?.total ?? 0" data-testid="usage-total" />
          <div class="hint">{{ rangeText }}</div>
        </a-card>
      </a-col>
      <a-col :xs="24" :sm="8">
        <a-card :bordered="false" class="stat-card">
          <a-statistic :title="$t('usage.topTool')" :value="topTool" />
        </a-card>
      </a-col>
      <a-col :xs="24" :sm="8">
        <a-card :bordered="false" class="stat-card">
          <a-statistic :title="$t('usage.topDatasource')" :value="topDatasource" />
        </a-card>
      </a-col>
    </a-row>

    <a-card :title="$t('usage.byDay')" class="mt-16">
      <template #extra>
        <a-radio-group v-model:value="days" size="small" button-style="solid" @change="load">
          <a-radio-button :value="7">{{ $t('usage.days7') }}</a-radio-button>
          <a-radio-button :value="30">{{ $t('usage.days30') }}</a-radio-button>
          <a-radio-button :value="90">{{ $t('usage.days90') }}</a-radio-button>
        </a-radio-group>
      </template>
      <AsyncState :loading="loading" :error="error" skeleton :retry="load">
        <a-empty v-if="!hasData" :description="$t('usage.empty')" />
        <v-chart v-else class="chart" :option="chartOption" autoresize data-testid="usage-chart" />
      </AsyncState>
    </a-card>

    <a-row :gutter="[16, 16]" class="mt-16">
      <a-col :xs="24" :lg="12">
        <a-card :title="$t('usage.byTool')">
          <a-table
            :data-source="summary?.by_tool ?? []"
            row-key="name"
            size="small"
            :pagination="false"
            :locale="{ emptyText: $t('usage.empty') }"
            data-testid="usage-by-tool"
          >
            <a-table-column key="name" :title="$t('usage.name')" data-index="name" />
            <a-table-column key="calls" :title="$t('usage.calls')" data-index="calls" />
          </a-table>
        </a-card>
      </a-col>
      <a-col :xs="24" :lg="12">
        <a-card :title="$t('usage.byDatasource')">
          <a-table
            :data-source="summary?.by_datasource ?? []"
            row-key="name"
            size="small"
            :pagination="false"
            :locale="{ emptyText: $t('usage.empty') }"
            data-testid="usage-by-datasource"
          >
            <a-table-column key="name" :title="$t('usage.name')" data-index="name" />
            <a-table-column key="calls" :title="$t('usage.calls')" data-index="calls" />
          </a-table>
        </a-card>
      </a-col>
    </a-row>
  </PageContainer>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { use } from 'echarts/core'
import { CanvasRenderer } from 'echarts/renderers'
import { LineChart } from 'echarts/charts'
import { GridComponent, TooltipComponent } from 'echarts/components'
import VChart from 'vue-echarts'
import PageContainer from '@/layout/PageContainer.vue'
import AsyncState from '@/components/AsyncState.vue'
import * as usageApi from '@/api/usage'
import { errorMessage } from '@/utils/errorMessage'

use([CanvasRenderer, LineChart, GridComponent, TooltipComponent])

const { t } = useI18n()
const days = ref(7)
const loading = ref(false)
const error = ref('')
const summary = ref<usageApi.UsageSummary | null>(null)

const byDay = computed(() => summary.value?.by_day ?? [])
const hasData = computed(() => byDay.value.some((d) => d.calls > 0))
const topTool = computed(() => summary.value?.by_tool[0]?.name ?? '-')
const topDatasource = computed(() => summary.value?.by_datasource[0]?.name ?? '-')
const rangeText = computed(() => {
  const s = summary.value
  if (!s) return ''
  return t('usage.range', { from: s.from.slice(0, 10), to: s.to.slice(0, 10) })
})

const chartOption = computed(() => ({
  tooltip: { trigger: 'axis' },
  grid: { left: 40, right: 20, top: 20, bottom: 30 },
  xAxis: {
    type: 'category',
    data: byDay.value.map((d) => d.name),
    axisLabel: { formatter: (value: string) => value.slice(5) },
  },
  yAxis: { type: 'value' },
  series: [
    {
      name: t('usage.calls'),
      type: 'line',
      smooth: true,
      data: byDay.value.map((d) => d.calls),
      areaStyle: {},
    },
  ],
}))

async function load() {
  loading.value = true
  error.value = ''
  try {
    summary.value = await usageApi.get(days.value)
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}

onMounted(load)
</script>

<style scoped>
.stat-card {
  height: 100%;
  border-radius: var(--app-radius-lg);
  box-shadow: var(--app-shadow-sm);
}

.hint {
  margin-top: 8px;
  font-size: 12px;
  opacity: 0.55;
}

.chart {
  height: 280px;
}
</style>
