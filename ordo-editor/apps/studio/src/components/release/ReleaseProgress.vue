<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import type { ReleaseExecution } from '@/api/types';
import { formatDateTime, formatElapsed } from '@/utils/date';
import {
  executionOutcome,
  executionProgress,
  executionTheme,
  instanceTheme,
  isLive,
} from '@/utils/release-status';

const props = defineProps<{
  execution: ReleaseExecution;
  /** The version the instances went back to, once a rollback is done. */
  rolledBackTo?: string | null;
}>();
const { t, locale } = useI18n();

const now = ref(Date.now());
const clock = setInterval(() => (now.value = Date.now()), 1000);
onUnmounted(() => clearInterval(clock));

const outcome = computed(() => executionOutcome(props.execution));
const theme = computed(() => (props.rolledBackTo ? 'default' : executionTheme(outcome.value)));
const label = computed(() =>
  props.rolledBackTo
    ? t('workbench.rolledBack', { version: props.rolledBackTo })
    : t(`releaseCenter.executionStatusMap.${outcome.value}`)
);

const instances = computed(() =>
  [...props.execution.instances].sort(
    (a, b) => a.batch_index - b.batch_index || a.instance_name.localeCompare(b.instance_name)
  )
);
// The server's word for an instance that never ran the ruleset.
const running = (version: string) => (version && version !== 'unreleased' ? version : '—');
const failures = computed(() => instances.value.filter((i) => i.status === 'failed'));

// A finished run took until its last instance was done, not until now.
const elapsed = computed(() => {
  const ends = props.execution.instances.map((i) => Date.parse(i.updated_at ?? '')).filter(Boolean);
  const end = isLive(props.execution) || !ends.length ? now.value : Math.max(...ends);
  return formatElapsed((end - Date.parse(props.execution.started_at)) / 1000);
});
const nextBatchIn = computed(() => {
  const at = Date.parse(props.execution.next_batch_at ?? '');
  const seconds = Math.ceil((at - now.value) / 1000);
  return isLive(props.execution) && seconds > 0 ? formatElapsed(seconds) : null;
});
</script>

<template>
  <div class="progress">
    <div class="progress__head">
      <t-tag :theme="theme" variant="light">{{ label }}</t-tag>
      <b>{{
        t('workbench.progress', {
          done: execution.summary.succeeded_instances,
          total: execution.summary.total_instances,
        })
      }}</b>
      <span v-if="execution.summary.failed_instances" class="is-failed">
        {{ t('releaseCenter.failed') }} {{ execution.summary.failed_instances }}
      </span>
      <span>
        {{ t('releaseCenter.batchLabel') }} {{ execution.current_batch }} /
        {{ execution.total_batches }}
      </span>
      <span v-if="nextBatchIn">{{ t('releaseCenter.nextBatchAt') }} {{ nextBatchIn }}</span>
      <span>{{ t('releaseCenter.elapsedTime') }} {{ elapsed }}</span>
      <span>
        {{ t('releaseCenter.startedAt') }} {{ formatDateTime(execution.started_at, locale) }}
      </span>
    </div>

    <div
      class="progress__bar"
      role="progressbar"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-valuenow="executionProgress(execution)"
      :aria-label="label"
    >
      <i :class="`is-${theme}`" :style="{ width: `${executionProgress(execution)}%` }" />
    </div>

    <ul v-if="failures.length" class="progress__failures" role="alert">
      <li v-for="item in failures" :key="item.id">
        <b>{{ item.instance_name }}</b> {{ item.message || t('releaseCenter.failed') }}
      </li>
    </ul>

    <div class="progress__table" tabindex="0" :aria-label="t('releaseCenter.instanceName')">
      <table>
        <thead>
          <tr>
            <th>{{ t('releaseCenter.batchLabel') }}</th>
            <th>{{ t('releaseCenter.instanceName') }}</th>
            <th>{{ t('releaseCenter.status') }}</th>
            <th>{{ t('releaseCenter.currentVersion') }}</th>
            <th>{{ t('releaseCenter.targetVersion') }}</th>
            <th>{{ t('releaseCenter.updatedAt') }}</th>
            <th>{{ t('releaseCenter.message') }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="item in instances" :key="item.id">
            <td>{{ item.batch_index }}</td>
            <td class="is-name">
              {{ item.instance_name }} <small v-if="item.zone">{{ item.zone }}</small>
            </td>
            <td>
              <t-tag :theme="instanceTheme(item.status)" variant="light" size="small">
                {{ t(`releaseCenter.instanceStatusMap.${item.status}`) }}
              </t-tag>
            </td>
            <td>
              <code>{{ running(item.current_version) }}</code>
            </td>
            <td>
              <code>{{ item.target_version }}</code>
            </td>
            <td>{{ formatDateTime(item.updated_at, locale) }}</td>
            <td>{{ item.message || '—' }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>

<style scoped>
.progress {
  font-size: 13px;
}

.progress__head {
  padding: 14px 16px 10px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 18px;
  color: var(--ordo-text-secondary);
}

.progress__head b {
  color: var(--ordo-text-primary);
  font-weight: 600;
}

.progress__head .is-failed {
  color: var(--ordo-error);
  font-weight: 600;
}

.progress__bar {
  height: 4px;
  margin: 0 16px 14px;
  border-radius: 2px;
  background: var(--ordo-bg-pressed);
  overflow: hidden;
}

.progress__bar i {
  display: block;
  height: 100%;
  background: var(--ordo-accent);
  transition: width 0.3s;
}

.progress__bar .is-success {
  background: var(--ordo-success);
}

.progress__bar .is-danger {
  background: var(--ordo-error);
}

.progress__bar .is-warning {
  background: var(--ordo-warning);
}

.progress__bar .is-default {
  background: var(--ordo-text-tertiary);
}

.progress__failures {
  margin: 0;
  padding: 10px 16px;
  list-style: none;
  background: var(--ordo-error-bg);
  color: var(--ordo-error);
  overflow-wrap: anywhere;
}

.progress__table {
  overflow-x: auto;
  border-top: 1px solid var(--ordo-border-light);
}

table {
  width: 100%;
  min-width: 720px;
  border-collapse: collapse;
}

th,
td {
  padding: 8px 12px;
  text-align: left;
  border-bottom: 1px solid var(--ordo-border-light);
}

th:first-child,
td:first-child {
  padding-left: 16px;
}

tbody tr:last-child td {
  border-bottom: 0;
}

th {
  background: var(--ordo-bg-toolbar);
  font-size: 12px;
  font-weight: 500;
  color: var(--ordo-text-secondary);
  white-space: nowrap;
}

td {
  color: var(--ordo-text-secondary);
}

.is-name,
td code {
  color: var(--ordo-text-primary);
}

code {
  font: 12px var(--ordo-font-mono);
}
</style>
