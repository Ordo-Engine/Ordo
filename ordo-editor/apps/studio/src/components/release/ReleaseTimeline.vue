<script setup lang="ts">
import { computed } from 'vue';
import { useI18n } from 'vue-i18n';
import type { ReleaseRequestHistoryEntry } from '@/api/types';
import { formatDateTime } from '@/utils/date';

const props = defineProps<{ entries: ReleaseRequestHistoryEntry[] }>();
const { t, te, locale } = useI18n();

const newestFirst = computed(() => [...props.entries].reverse());

const label = (key: string, fallback: string) => (te(key) || te(key, 'en') ? t(key) : fallback);
const action = (name: string) => label(`releaseCenter.historyActionMap.${name}`, name);

const STATUS_MAPS: Record<string, string> = {
  request: 'statusMap',
  approval: 'approvalMap',
  execution: 'executionStatusMap',
  instance: 'instanceStatusMap',
};

function status(scope: string, value: string | null | undefined) {
  return value ? label(`releaseCenter.${STATUS_MAPS[scope]}.${value}`, value) : null;
}

function statusFlow(entry: ReleaseRequestHistoryEntry) {
  const flow = [status(entry.scope, entry.from_status), status(entry.scope, entry.to_status)];
  return flow.filter(Boolean).join(' → ');
}

function headline({ action: name, detail }: ReleaseRequestHistoryEntry) {
  const about = detail.instance_name
    ? String(detail.instance_name)
    : detail.batch_index
      ? `${t('releaseCenter.batchLabel')} ${detail.batch_index}`
      : detail.reviewer_name
        ? String(detail.reviewer_name)
        : null;
  return [action(name), about].filter(Boolean).join(' · ');
}

const FIELDS: Array<[string, string]> = [
  ['reason', 'reason'],
  ['version', 'version'],
  ['renumbered_from', 'renumberedFrom'],
  ['environment_name', 'environment'],
  ['policy_name', 'policy'],
  ['total_batches', 'totalBatches'],
  ['rollback_version', 'rollbackVersion'],
  ['wait_seconds', 'waitSeconds'],
  ['message', 'message'],
  ['error', 'error'],
];

function facts({ detail }: ReleaseRequestHistoryEntry) {
  return FIELDS.filter(([key]) => detail[key] !== undefined && detail[key] !== null).map(
    ([key, name]) => ({
      name: t(`releaseCenter.historyField.${name}`),
      value: key === 'reason' ? action(String(detail[key])) : String(detail[key]),
    })
  );
}

// Rollouts are recorded under the worker's own name, not a person's.
function actor(entry: ReleaseRequestHistoryEntry) {
  if (entry.actor_type === 'system') return t('releaseCenter.systemActor');
  return entry.actor_name || entry.actor_email || entry.actor_id || t('releaseCenter.systemActor');
}
</script>

<template>
  <p v-if="!entries.length" class="timeline__empty">{{ t('releaseCenter.historyEmpty') }}</p>
  <ol v-else class="timeline">
    <li v-for="entry in newestFirst" :key="entry.id">
      <time :datetime="entry.created_at">{{ formatDateTime(entry.created_at, locale, true) }}</time>
      <span class="timeline__scope">{{
        label(`workbench.scope.${entry.scope}`, entry.scope)
      }}</span>
      <div>
        <p>
          <b>{{ headline(entry) }}</b>
          <span v-if="statusFlow(entry)">{{ statusFlow(entry) }}</span>
        </p>
        <p v-if="entry.detail.comment">{{ entry.detail.comment }}</p>
        <p v-if="facts(entry).length" class="timeline__facts">
          <span v-for="fact in facts(entry)" :key="fact.name"
            >{{ fact.name }} {{ fact.value }}</span
          >
        </p>
        <details>
          <summary>{{ t('releaseCenter.rawDetail') }}</summary>
          <pre tabindex="0">{{ JSON.stringify(entry.detail, null, 2) }}</pre>
        </details>
      </div>
      <span class="timeline__actor">{{ actor(entry) }}</span>
    </li>
  </ol>
</template>

<style scoped>
.timeline {
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: 13px;
}

.timeline li {
  padding: 10px 16px;
  display: grid;
  grid-template-columns: 148px 64px minmax(0, 1fr) auto;
  gap: 4px 12px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.timeline li:last-child {
  border-bottom: 0;
}

.timeline p {
  margin: 0;
  overflow-wrap: anywhere;
}

.timeline p + p {
  margin-top: 2px;
}

.timeline b {
  margin-right: 10px;
  font-weight: 600;
}

time,
.timeline__scope,
.timeline__actor,
.timeline__facts,
.timeline p > span,
.timeline__empty,
summary {
  color: var(--ordo-text-secondary);
}

time {
  font-variant-numeric: tabular-nums;
}

.timeline__facts {
  display: flex;
  flex-wrap: wrap;
  gap: 0 14px;
  font-size: 12px;
}

summary {
  width: fit-content;
  margin-top: 2px;
  font-size: 12px;
  cursor: pointer;
}

pre {
  max-height: 320px;
  margin: 6px 0 0;
  padding: 10px 12px;
  overflow: auto;
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-secondary);
  font: 12px/1.5 var(--ordo-font-mono);
}

.timeline__empty {
  margin: 0;
  padding: 32px 16px;
  text-align: center;
}

@media (max-width: 720px) {
  .timeline li {
    grid-template-columns: auto minmax(0, 1fr) auto;
  }

  .timeline li > div {
    grid-column: 1 / -1;
    grid-row: 2;
  }
}
</style>
