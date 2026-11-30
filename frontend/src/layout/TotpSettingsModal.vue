<template>
  <a-modal v-model:open="visible" :title="$t('security.title')" :footer="null" width="440px">
    <a-spin :spinning="loading">
      <template v-if="status">
        <a-alert
          v-if="status.enabled"
          class="block"
          type="success"
          show-icon
          :message="$t('security.enabled')"
        />
        <a-alert
          v-else-if="status.pending && !secret"
          class="block"
          type="info"
          show-icon
          :message="$t('security.pending')"
        />

        <template v-if="status.enabled">
          <p class="hint">{{ $t('security.disableHint') }}</p>
          <a-form layout="vertical" :model="disableForm" @finish="onDisable">
            <a-form-item :label="$t('security.password')">
              <a-input-password
                v-model:value="disableForm.password"
                autocomplete="current-password"
                data-testid="totp-disable-password"
              />
            </a-form-item>
            <a-form-item :label="$t('security.code')">
              <a-input
                v-model:value="disableForm.code"
                :maxlength="6"
                inputmode="numeric"
                autocomplete="one-time-code"
                data-testid="totp-disable-code"
              />
            </a-form-item>
            <a-button danger html-type="submit" block :loading="busy" data-testid="totp-disable-submit">
              {{ $t('security.disable') }}
            </a-button>
          </a-form>
        </template>

        <template v-else-if="secret">
          <p class="hint">{{ $t('security.setupHint') }}</p>
          <a-descriptions :column="1" size="small" bordered>
            <a-descriptions-item :label="$t('security.secret')">
              <code data-testid="totp-secret">{{ secret.secret }}</code>
            </a-descriptions-item>
            <a-descriptions-item :label="$t('security.otpauth')">
              <a-typography-paragraph class="otpauth" :copyable="{ text: secret.otpauth_url }">
                {{ secret.otpauth_url }}
              </a-typography-paragraph>
            </a-descriptions-item>
          </a-descriptions>
          <a-form layout="vertical" :model="activateForm" class="mt" @finish="onActivate">
            <a-form-item :label="$t('security.code')">
              <a-input
                v-model:value="activateForm.code"
                :maxlength="6"
                inputmode="numeric"
                autocomplete="one-time-code"
                data-testid="totp-activate-code"
              />
            </a-form-item>
            <a-button
              type="primary"
              html-type="submit"
              block
              :loading="busy"
              data-testid="totp-activate-submit"
            >
              {{ $t('security.activate') }}
            </a-button>
          </a-form>
        </template>

        <template v-else>
          <p class="hint">{{ $t('security.setupIntro') }}</p>
          <a-form layout="vertical" :model="setupForm" @finish="onSetup">
            <a-form-item :label="$t('security.password')">
              <a-input-password
                v-model:value="setupForm.password"
                autocomplete="current-password"
                data-testid="totp-setup-password"
              />
            </a-form-item>
            <a-button type="primary" html-type="submit" block :loading="busy" data-testid="totp-setup-submit">
              {{ $t('security.setup') }}
            </a-button>
          </a-form>
        </template>
      </template>
    </a-spin>
  </a-modal>
</template>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import * as authApi from '@/api/auth'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ (e: 'update:open', value: boolean): void }>()
const { t } = useI18n()

const visible = computed({
  get: () => props.open,
  set: (value: boolean) => emit('update:open', value),
})

const status = ref<authApi.TotpStatus | null>(null)
const secret = ref<authApi.TotpSetup | null>(null)
const setupForm = reactive({ password: '' })
const activateForm = reactive({ code: '' })
const disableForm = reactive({ password: '', code: '' })
const loading = ref(false)
const busy = ref(false)

function clearInputs() {
  setupForm.password = ''
  activateForm.code = ''
  disableForm.password = ''
  disableForm.code = ''
}

async function reload() {
  clearInputs()
  loading.value = true
  try {
    status.value = await authApi.getTotpStatus()
  } catch {
    status.value = null
  } finally {
    loading.value = false
  }
}

watch(
  () => props.open,
  (open) => {
    if (open) {
      secret.value = null
      void reload()
    }
  },
)

async function onSetup() {
  busy.value = true
  try {
    secret.value = await authApi.setupTotp(setupForm.password)
    await reload()
  } catch {
    // 由响应拦截器提示（密码错误 / 已启用 409）
  } finally {
    busy.value = false
  }
}

async function onActivate() {
  busy.value = true
  try {
    await authApi.activateTotp(activateForm.code.trim())
    message.success(t('security.enabledToast'))
    secret.value = null
    await reload()
  } catch {
    // 验证码错误 / 过期
  } finally {
    busy.value = false
  }
}

async function onDisable() {
  busy.value = true
  try {
    await authApi.disableTotp(disableForm.password, disableForm.code.trim())
    message.success(t('security.disabledToast'))
    await reload()
  } catch {
    // 密码 / 验证码错误
  } finally {
    busy.value = false
  }
}
</script>

<style scoped>
.block {
  margin-bottom: 16px;
}

.hint {
  margin: 12px 0;
  color: var(--app-text-secondary);
  font-size: 13px;
}

.mt {
  margin-top: 16px;
}

.otpauth {
  margin-bottom: 0;
  word-break: break-all;
}
</style>
