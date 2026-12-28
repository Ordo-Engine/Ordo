<script setup lang="ts">
/** Says that the server couldn't be asked, above content that stays usable. */
import { computed } from 'vue';
import { ErrorCircleIcon } from 'tdesign-icons-vue-next';
import { useI18n } from 'vue-i18n';
import { connection } from '@/api/connection';

defineProps<{ retrying: boolean }>();
defineEmits<{ retry: [] }>();
const { t } = useI18n();
const message = computed(() =>
  t(connection.unreachable ? 'connection.unreachable' : 'connection.badAnswer')
);
</script>

<template>
  <div class="retry-notice" role="alert">
    <ErrorCircleIcon size="16px" />
    <span>{{ message }}</span>
    <t-button
      size="small"
      variant="outline"
      type="button"
      :loading="retrying"
      @click="$emit('retry')"
    >
      {{ t('connection.retry') }}
    </t-button>
  </div>
</template>

<style scoped>
.retry-notice {
  padding: 8px 8px 8px 12px;
  display: flex;
  align-items: center;
  gap: 8px;
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-warning-bg);
  color: var(--ordo-warning);
  font-size: 13px;
}

.retry-notice span:not([class]) {
  flex: 1;
  min-width: 0;
}

.retry-notice > .t-icon {
  flex-shrink: 0;
}
</style>
