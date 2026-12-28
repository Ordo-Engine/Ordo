<script setup lang="ts">
/** In place of content that could not be loaded, which must not look like no content. */
import { watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { connection } from '@/api/connection';

defineProps<{ message: string }>();
const emit = defineEmits<{ retry: [] }>();
const { t } = useI18n();

// The shell also has a retry, for the connection.
watch(
  () => connection.unreachable,
  (unreachable) => {
    if (!unreachable) emit('retry');
  }
);
</script>

<template>
  <div class="load-failed" role="alert">
    <p>{{ message }}</p>
    <t-button variant="outline" @click="$emit('retry')">{{ t('connection.retry') }}</t-button>
  </div>
</template>

<style scoped>
.load-failed {
  padding: 40px 16px;
  text-align: center;
}

.load-failed p {
  margin: 0 0 12px;
  color: var(--ordo-text-primary);
  overflow-wrap: anywhere;
}
</style>
