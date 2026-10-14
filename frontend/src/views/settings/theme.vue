<template>
  <div class="theme-settings">
    <a-form layout="vertical" class="theme-form">
      <a-form-item :label="$t('settings.themeMode')">
        <a-radio-group :value="mode" button-style="solid" @change="onModeChange">
          <a-radio-button value="light">{{ $t('settings.light') }}</a-radio-button>
          <a-radio-button value="dark">{{ $t('settings.dark') }}</a-radio-button>
        </a-radio-group>
      </a-form-item>
      <a-form-item :label="$t('settings.themeColor')">
        <div class="colors">
          <span
            v-for="c in COLORS"
            :key="c"
            class="swatch"
            :class="{ active: color === c }"
            :style="{ background: c }"
            @click="onColorChange(c)"
          />
        </div>
      </a-form-item>
    </a-form>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useAppStore } from '@/stores/app'

const props = defineProps<{ modelValue?: string }>()
const emit = defineEmits<{ (e: 'change', v: string): void }>()

const COLORS = ['#1677ff', '#722ed1', '#13c2c2', '#52c41a', '#fa8c16', '#eb2f96']

const appStore = useAppStore()
const mode = computed(() => appStore.themeMode)
const color = computed(() => props.modelValue || appStore.primaryColor)

function onModeChange(e: any) {
  applyMode(e.target.value)
}
function applyMode(m: 'light' | 'dark') {
  if (appStore.themeMode !== m) appStore.toggleTheme()
}
function onColorChange(c: string) {
  appStore.setPrimaryColor(c)
  emit('change', c)
}
</script>

<style scoped>
.theme-form {
  max-width: 360px;
}

.colors {
  display: flex;
  gap: 10px;
}

.swatch {
  width: 28px;
  height: 28px;
  border-radius: 4px;
  cursor: pointer;
  border: 2px solid transparent;
}

.swatch.active {
  border-color: rgb(0 0 0 / 60%);
}
</style>
