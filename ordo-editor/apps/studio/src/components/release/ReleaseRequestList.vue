<script setup lang="ts">
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import type { ReleaseRequest } from '@/api/types';
import { useAuthStore } from '@/stores/auth';
import { formatDateTime } from '@/utils/date';
import { requestTheme } from '@/utils/release-status';

defineProps<{ requests: ReleaseRequest[]; compact?: boolean }>();
const route = useRoute();
const { t, locale } = useI18n();
const auth = useAuthStore();

const awaitsMe = (request: ReleaseRequest) =>
  request.status === 'pending_approval' &&
  request.approvals.some((a) => a.reviewer_id === auth.user?.id && a.decision === 'pending');

const approved = (request: ReleaseRequest) =>
  t('workbench.approved', {
    n: request.approvals.filter((a) => a.decision === 'approved').length,
    total: request.request_snapshot.min_approvals ?? request.approvals.length,
  });
</script>

<template>
  <p v-if="!requests.length" class="requests__empty">{{ t('releaseCenter.requestEmpty') }}</p>
  <ul v-else class="requests" :class="{ 'is-compact': compact }">
    <li v-for="request in requests" :key="request.id">
      <RouterLink
        :to="{
          name: 'project-release-request-detail',
          params: { ...route.params, releaseId: request.id },
        }"
      >
        <span class="requests__status">
          <t-tag :theme="requestTheme(request.status)" variant="light" size="small">
            {{
              awaitsMe(request)
                ? t('workbench.awaitingYou')
                : t(`releaseCenter.statusMap.${request.status}`)
            }}
          </t-tag>
        </span>
        <span class="requests__title">
          <b>{{ request.title }}</b>
          <span v-if="!compact">{{ request.change_summary }}</span>
        </span>
        <span class="requests__rule">
          <code>{{ request.ruleset_name }}</code> <code>{{ request.version }}</code>
        </span>
        <span>{{ request.environment_name }}</span>
        <template v-if="!compact">
          <span>{{ request.status === 'pending_approval' ? approved(request) : '' }}</span>
          <span>{{ request.created_by_name || request.created_by }}</span>
          <time :datetime="request.created_at">{{
            formatDateTime(request.created_at, locale)
          }}</time>
        </template>
      </RouterLink>
    </li>
  </ul>
</template>

<style scoped>
.requests {
  margin: 0;
  padding: 0;
  list-style: none;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  overflow: hidden;
  font-size: 13px;
}

.requests.is-compact {
  border: 0;
  border-radius: 0;
}

.requests li + li {
  border-top: 1px solid var(--ordo-border-light);
}

.requests a {
  padding: 10px 16px;
  display: grid;
  grid-template-columns: 104px minmax(160px, 1fr) 200px 88px 112px 104px 128px;
  align-items: center;
  gap: 4px 16px;
  color: var(--ordo-text-secondary);
  text-decoration: none;
}

.requests.is-compact a {
  grid-template: 'title status' 'rule environment' / minmax(0, 1fr) auto;
}

.is-compact .requests__title {
  grid-area: title;
}

.is-compact .requests__status {
  grid-area: status;
}

.is-compact a > :not(.requests__title, .requests__rule) {
  justify-self: end;
}

.requests a:hover {
  background: var(--ordo-bg-item-hover);
}

.requests a:focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.requests a > span {
  min-width: 0;
  overflow-wrap: anywhere;
}

.requests__title b {
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.requests__title span {
  display: block;
  font-size: 12px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

code {
  font: 12px var(--ordo-font-mono);
  color: var(--ordo-text-primary);
}

time {
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.requests__empty {
  margin: 0;
  padding: 40px 16px;
  text-align: center;
  color: var(--ordo-text-secondary);
}

@media (max-width: 1180px) {
  .requests a {
    grid-template-columns: 104px minmax(0, 1fr) 200px 88px 112px;
  }

  .requests a > :nth-child(n + 6) {
    display: none;
  }
}

@media (max-width: 860px) {
  .requests:not(.is-compact) a {
    display: flex;
    flex-wrap: wrap;
    padding: 10px 12px;
  }

  .requests:not(.is-compact) .requests__title {
    flex-basis: 100%;
    order: -1;
  }

  .requests a > span:empty {
    display: none;
  }
}
</style>
