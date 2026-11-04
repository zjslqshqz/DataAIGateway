<template>
  <div class="login-page">
    <section class="login-hero">
      <div class="hero-brand">
        <span class="hero-mark" aria-hidden="true">D</span>
        <span>{{ $t('common.appName') }}</span>
      </div>
      <h1 class="hero-title">{{ $t('login.heroTitle') }}</h1>
      <p class="hero-copy">{{ $t('login.heroCopy') }}</p>
      <ul class="hero-points">
        <li>{{ $t('login.heroPoint1') }}</li>
        <li>{{ $t('login.heroPoint2') }}</li>
        <li>{{ $t('login.heroPoint3') }}</li>
      </ul>
    </section>

    <section class="login-panel">
      <a-card class="login-card" :bordered="false">
        <div class="card-title">{{ $t('login.cardTitle') }}</div>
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
              autofocus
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
      <p class="login-foot">{{ $t('login.foot') }}</p>
    </section>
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
  display: grid;
  grid-template-columns: minmax(0, 1.05fr) minmax(360px, 0.95fr);
  background: var(--app-bg-layout);
}

/* 品牌区：产品定位 + 三条能力，纯 CSS 背景，不引入图片资源。 */
.login-hero {
  position: relative;
  overflow: hidden;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 18px;
  padding: 64px clamp(32px, 6vw, 96px);
  background: var(--app-hero-bg);
  color: var(--app-hero-fg);
}

.login-hero::after {
  content: '';
  position: absolute;
  inset: 0;
  background-image:
    linear-gradient(var(--app-hero-grid) 1px, transparent 1px),
    linear-gradient(90deg, var(--app-hero-grid) 1px, transparent 1px);
  background-size: 48px 48px;
  pointer-events: none;
}

.hero-brand,
.hero-title,
.hero-copy,
.hero-points {
  position: relative;
  z-index: 1;
}

.hero-brand {
  display: flex;
  align-items: center;
  gap: 10px;
  font-weight: 600;
  letter-spacing: 0.2px;
}

.hero-mark {
  width: 32px;
  height: 32px;
  display: grid;
  place-items: center;
  border-radius: 9px;
  font-weight: 700;
  background: linear-gradient(135deg, var(--app-brand-solid-from), var(--app-brand-solid-to));
}

.hero-title {
  margin: 8px 0 0;
  max-width: 16ch;
  font-size: clamp(28px, 3vw, 40px);
  line-height: 1.2;
  letter-spacing: -0.02em;
}

.hero-copy {
  margin: 0;
  max-width: 46ch;
  font-size: 15px;
  line-height: 1.7;
  color: var(--app-hero-muted);
}

.hero-points {
  margin: 8px 0 0;
  padding: 0;
  list-style: none;
  display: grid;
  gap: 10px;
  font-size: 14px;
  color: var(--app-hero-muted);
}

.hero-points li {
  display: flex;
  align-items: center;
  gap: 10px;
}

.hero-points li::before {
  content: '';
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--app-accent);
  flex: 0 0 auto;
}

/* 表单区 */
.login-panel {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 16px;
  padding: 40px 24px;
}

.login-card {
  width: 100%;
  max-width: 400px;
  border-radius: var(--app-radius-lg);
  box-shadow: var(--app-shadow);
}

.card-title {
  margin-bottom: 20px;
  font-size: 18px;
  font-weight: 600;
}

.login-foot {
  margin: 0;
  color: var(--app-text-quaternary);
  font-size: 12px;
}

/* 窄屏：品牌区收成一条抬头，表单占满。 */
@media (width <= 860px) {
  .login-page {
    grid-template-columns: 1fr;
  }

  .login-hero {
    padding: 24px;
    gap: 0;
  }

  .hero-title {
    margin-top: 14px;
    max-width: none;
    font-size: 22px;
  }

  .hero-copy,
  .hero-points {
    display: none;
  }

  .login-panel {
    justify-content: flex-start;
    padding: 20px 16px 40px;
  }
}
</style>
