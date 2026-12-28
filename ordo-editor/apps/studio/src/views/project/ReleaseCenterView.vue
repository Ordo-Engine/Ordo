<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { releaseApi, unlessForbidden } from '@/api/platform-client';
import type { ReleaseExecution, ReleaseExecutionEvent, ReleaseRequest } from '@/api/types';
import { StudioPageHeader } from '@/components/ui';
import ReleaseNav from '@/components/project/ReleaseNav.vue';
import LoadFailed from '@/components/release/LoadFailed.vue';
import ReleaseProgress from '@/components/release/ReleaseProgress.vue';
import ReleaseRequestList from '@/components/release/ReleaseRequestList.vue';
import { useAuthStore } from '@/stores/auth';
import { isLive } from '@/utils/release-status';

const route = useRoute();
const { t, locale } = useI18n();
const auth = useAuthStore();
const orgId = route.params.orgId as string;
const projectId = route.params.projectId as string;

const loading = ref(true);
const loadError = ref<string | null>(null);
const requests = ref<ReleaseRequest[]>([]);
const policyCount = ref(0);
const execution = ref<ReleaseExecution | null>(null);
const events = ref<ReleaseExecutionEvent[]>([]);
const showEvents = ref(false);

const count = (status: string) => requests.value.filter((r) => r.status === status).length;
const executed = computed(
  () => requests.value.find((r) => r.id === execution.value?.request_id) ?? null
);
const rolledBackTo = computed(() =>
  executed.value?.status === 'rolled_back'
    ? executed.value.version_diff.rollback_version ?? null
    : null
);

async function refresh() {
  [requests.value, execution.value] = await Promise.all([
    releaseApi.listRequests(auth.token!, orgId, projectId),
    unlessForbidden(releaseApi.getCurrentExecution(auth.token!, orgId, projectId)),
  ]);
  if (showEvents.value) await loadEvents();
}

async function loadEvents() {
  const current = execution.value;
  if (!current) return;
  events.value = await releaseApi
    .getExecutionEvents(auth.token!, orgId, projectId, current.request_id, current.id)
    .catch(() => events.value);
}

function toggleEvents() {
  showEvents.value = !showEvents.value;
  if (showEvents.value) void loadEvents();
}

async function load() {
  if (!auth.token) return;
  loading.value = true;
  loadError.value = null;
  try {
    const [policies] = await Promise.all([
      releaseApi.listPolicies(auth.token, orgId, projectId),
      refresh(),
    ]);
    policyCount.value = policies.length;
  } catch (e: any) {
    loadError.value = e.message || t('common.loadFailed');
  } finally {
    loading.value = false;
  }
}

let polling = false;
const poll = setInterval(async () => {
  if (polling || !(isLive(execution.value) || count('executing'))) return;
  polling = true;
  await refresh().catch(() => {});
  polling = false;
}, 2000);

onMounted(load);
onUnmounted(() => clearInterval(poll));
</script>

<template>
  <div class="release-page">
    <StudioPageHeader :title="t('releaseCenter.title')" />
    <ReleaseNav />

    <t-skeleton
      v-if="loading"
      theme="paragraph"
      animation="gradient"
      :row-col="[{ width: '30%' }, { width: '96%' }, { width: '80%' }]"
    />
    <LoadFailed v-else-if="loadError" :message="loadError" @retry="load" />

    <template v-else>
      <dl class="figures">
        <div>
          <dt>{{ t('releaseCenter.pendingApprovals') }}</dt>
          <dd>{{ count('pending_approval') }}</dd>
        </div>
        <div>
          <dt>{{ t('releaseCenter.activeExecutions') }}</dt>
          <dd>{{ count('executing') }}</dd>
        </div>
        <div>
          <dt>{{ t('releaseCenter.policyCount') }}</dt>
          <dd>{{ policyCount }}</dd>
        </div>
      </dl>

      <div class="overview">
        <section class="panel">
          <header>
            <h2>{{ t('workbench.lastExecution') }}</h2>
            <RouterLink
              v-if="executed"
              :to="{
                name: 'project-release-request-detail',
                params: { orgId, projectId, releaseId: executed.id },
              }"
              >{{ executed.title }}</RouterLink
            >
            <t-button v-if="execution" variant="text" size="small" @click="toggleEvents">
              {{
                t(
                  showEvents
                    ? 'releaseCenter.monitoring.hideEventLog'
                    : 'releaseCenter.monitoring.showEventLog'
                )
              }}
            </t-button>
          </header>
          <ReleaseProgress v-if="execution" :execution="execution" :rolled-back-to="rolledBackTo" />
          <p v-else class="panel__empty">{{ t('releaseCenter.executionEmpty') }}</p>
          <div v-if="execution && showEvents" class="events">
            <p v-if="!events.length">{{ t('releaseCenter.monitoring.noEvents') }}</p>
            <p v-for="event in events" :key="event.id">
              <time :datetime="event.created_at">{{
                new Date(event.created_at).toLocaleTimeString(locale, { hour12: false })
              }}</time>
              <code>{{ event.event_type }}</code>
            </p>
          </div>
        </section>

        <section class="panel">
          <header>
            <h2>{{ t('releaseCenter.recentRequestsTitle') }}</h2>
          </header>
          <ReleaseRequestList :requests="requests.slice(0, 5)" compact />
        </section>
      </div>
    </template>
  </div>
</template>

<style scoped>
.release-page {
  height: 100%;
  padding: 16px 20px 24px;
  overflow-y: auto;
  font-size: 13px;
}

.figures {
  margin: 0 0 16px;
  display: flex;
  flex-wrap: wrap;
  gap: 8px 32px;
}

.figures > div {
  display: flex;
  align-items: baseline;
  gap: 8px;
}

.figures dt {
  color: var(--ordo-text-secondary);
}

.figures dd {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.overview {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 360px;
  align-items: start;
  gap: 16px;
}

.panel {
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  overflow: hidden;
}

.panel header {
  min-height: 40px;
  padding: 4px 16px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 2px 12px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.panel header .t-button {
  margin-left: auto;
}

.panel h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}

.panel a {
  color: var(--ordo-accent);
  overflow-wrap: anywhere;
}

.panel__empty {
  margin: 0;
  padding: 40px 16px;
  text-align: center;
  color: var(--ordo-text-secondary);
}

.events {
  max-height: 260px;
  padding: 10px 16px;
  overflow: auto;
  border-top: 1px solid var(--ordo-border-light);
  color: var(--ordo-text-secondary);
}

.events p {
  margin: 0;
  line-height: 1.8;
}

.events code {
  margin-left: 12px;
  font: 12px var(--ordo-font-mono);
  color: var(--ordo-text-primary);
}

@media (max-width: 1180px) {
  .overview {
    grid-template-columns: minmax(0, 1fr);
  }
}

@media (max-width: 720px) {
  .release-page {
    padding: 12px;
  }
}
</style>
