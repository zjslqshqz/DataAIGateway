<template>
  <a-alert
    v-if="visible"
    class="support-banner"
    type="warning"
    show-icon
    data-testid="support-banner"
    :message="$t('support.banner', { tenant: session?.targetTenant ?? '' })"
  >
    <template #description>
      <div class="row">
        <span data-testid="support-remaining">
          {{ $t('support.remaining', { time: remaining }) }}
        </span>
        <a-button size="small" danger :loading="ending" data-testid="support-end" @click="end">
          {{ $t('support.end') }}
        </a-button>
      </div>
    </template>
  </a-alert>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import * as supportApi from '@/api/support'
import { clearSupportSession, remainingMs, saveSupportSession, supportSession } from '@/utils/supportSession'

const { t } = useI18n()
const ending = ref(false)
const now = ref(Date.now())
let timer: ReturnType<typeof setInterval> | undefined

const session = computed(() => supportSession.value)
/** Expiry is decided client-side for display only; the server re-checks every request. */
const visible = computed(() => !!session.value && remainingMs() > 0)

const remaining = computed(() => {
  const ms = Math.max(0, Date.parse(session.value?.expiresAt ?? '') - now.value)
  const total = Math.floor(ms / 1000)
  const mm = String(Math.floor(total / 60)).padStart(2, '0')
  const ss = String(total % 60).padStart(2, '0')
  return `${mm}:${ss}`
})

async function end() {
  const current = session.value
  if (!current) return
  ending.value = true
  try {
    await supportApi.close(current.id)
    clearSupportSession()
    message.success(t('support.ended'))
  } catch {
    // 404（已过期 / 已结束）和网络错误都由拦截器提示；这里只保证本地状态不残留
    clearSupportSession()
  } finally {
    ending.value = false
  }
}

onMounted(async () => {
  timer = setInterval(() => {
    now.value = Date.now()
    if (!visible.value && supportSession.value) clearSupportSession()
  }, 1000)

  // 刷新后以服务端为准：本地有时但服务端已无（过期 / 别处结束）⇒ 清掉
  if (!supportSession.value) return
  try {
    const active = await supportApi.list()
    const mine = active.find((item) => item.id === supportSession.value?.id)
    if (mine) {
      saveSupportSession({
        id: mine.id,
        targetTenant: mine.target_tenant,
        expiresAt: mine.expires_at,
      })
    } else {
      clearSupportSession()
    }
  } catch {
    // 列表失败不影响当前展示；下一次真实请求会由服务端裁决
  }
})

onBeforeUnmount(() => {
  if (timer) clearInterval(timer)
})
</script>

<style scoped>
.support-banner {
  margin-bottom: 12px;
}

.row {
  display: flex;
  align-items: center;
  gap: 12px;
}
</style>
