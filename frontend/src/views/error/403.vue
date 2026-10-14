<template>
  <a-result status="403" :title="$t('error.403')">
    <template #extra>
      <a-button type="primary" @click="$router.push('/dashboard')">
        {{ $t('common.backHome') }}
      </a-button>
    </template>
  </a-result>
</template>

<script setup lang="ts"></script>
