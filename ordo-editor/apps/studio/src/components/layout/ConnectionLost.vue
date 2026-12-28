<script setup lang="ts">
/** Shown where a page would have to pretend its data is empty. */
import { useI18n } from 'vue-i18n';

defineProps<{ retrying: boolean }>();
defineEmits<{ retry: [] }>();
const { t } = useI18n();
</script>

<template>
  <div class="connection-lost" role="alert">
    <t-icon name="cloud" size="40px" />
    <h2>{{ t('connection.unreachable') }}</h2>
    <t-button theme="primary" :loading="retrying" @click="$emit('retry')">
      {{ t('connection.retry') }}
    </t-button>
  </div>
</template>

<style scoped>
.connection-lost {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 16px;
  color: var(--ordo-text-tertiary);
}

.connection-lost h2 {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}
</style>
