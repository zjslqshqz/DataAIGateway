<template>
  <div class="login-page">
    <a-card class="login-card" :bordered="false">
      <div class="brand">{{ $t('common.appName') }}</div>
      <a-form layout="vertical" :model="form" @finish="onSubmit">
        <a-form-item
          name="username"
          :label="$t('login.username')"
          :rules="[{ required: true, message: $t('login.usernameRequired') }]"
        >
          <a-input
            v-model:value="form.username"
            size="large"
            allow-clear
            data-testid="login-username"
            :placeholder="$t('login.username')"
          >
            <template #prefix><UserOutlined /></template>
          </a-input>
        </a-form-item>
        <a-form-item
          name="password"
          :label="$t('login.password')"
          :rules="[{ required: true, message: $t('login.passwordRequired') }]"
        >
          <a-input-password
            v-model:value="form.password"
            size="large"
            data-testid="login-password"
            :placeholder="$t('login.password')"
          >
            <template #prefix><LockOutlined /></template>
          </a-input-password>
        </a-form-item>
        <a-form-item name="tenant" :label="$t('login.tenant')">
          <a-input
            v-model:value="form.tenant"
            size="large"
            allow-clear
            data-testid="login-tenant"
            :placeholder="$t('login.tenantPlaceholder')"
          >
            <template #prefix><TeamOutlined /></template>
          </a-input>
        </a-form-item>
        <a-form-item>
          <a-button
            type="primary"
            html-type="submit"
            size="large"
            block
            data-testid="login-submit"
            :loading="loading"
          >
            {{ $t('login.submit') }}
          </a-button>
        </a-form-item>
      </a-form>
    </a-card>
  </div>
</template>

<script setup lang="ts">
import { reactive, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { message } from 'ant-design-vue'
import { useI18n } from 'vue-i18n'
import { LockOutlined, TeamOutlined, UserOutlined } from '@ant-design/icons-vue'
import { useUserStore } from '@/stores/user'

const router = useRouter()
const route = useRoute()
const { t } = useI18n()
const userStore = useUserStore()

const loading = ref(false)
const form = reactive({ username: '', password: '', tenant: '' })

async function onSubmit() {
  loading.value = true
  try {
    await userStore.doLogin(form.username, form.password, form.tenant)
    message.success(t('login.success'))
    const redirect = (route.query.redirect as string) || '/dashboard'
    router.push(redirect)
  } catch {
    // 错误提示由 request 响应拦截器统一弹出
  } finally {
    loading.value = false
  }
}
</script>

<style scoped>
.login-page {
  min-height: 100vh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: linear-gradient(135deg, var(--app-brand-from), var(--app-brand-to));
}

.login-card {
  width: 100%;
  max-width: 380px;
  box-shadow: var(--app-shadow);
}

.brand {
  text-align: center;
  font-size: 20px;
  font-weight: 600;
  margin-bottom: 24px;
}
</style>
