<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { DialogPlugin, MessagePlugin } from 'tdesign-vue-next';
import { releaseApi } from '@/api/platform-client';
import type { ReleaseExecution, ReleaseRequest, ReleaseRequestHistoryEntry } from '@/api/types';
import { StudioPageHeader } from '@/components/ui';
import ReleaseNav from '@/components/project/ReleaseNav.vue';
import { useRolloutStrategyLabel } from '@/constants/release-center';
import { useAuthStore } from '@/stores/auth';
import { useRbacStore } from '@/stores/rbac';

const route = useRoute();
const router = useRouter();
const { t } = useI18n();
const labelRolloutStrategy = useRolloutStrategyLabel();
const auth = useAuthStore();
const rbacStore = useRbacStore();

const loading = ref(false);
const reviewLoading = ref(false);
const executeLoading = ref(false);
const controlLoading = ref<'pause' | 'resume' | 'rollback' | null>(null);
const request = ref<ReleaseRequest | null>(null);
const execution = ref<ReleaseExecution | null>(null);
const history = ref<ReleaseRequestHistoryEntry[]>([]);
const elapsedSeconds = ref(0);
const clockNow = ref(Date.now());
const activeTab = ref('overview');

let pollTimer: ReturnType<typeof setInterval> | null = null;
let clockTimer: ReturnType<typeof setInterval> | null = null;

const reviewDialog = ref<{ visible: boolean; mode: 'approve' | 'reject'; comment: string }>({
  visible: false,
  mode: 'approve',
  comment: '',
});

const canApprove = computed(() => rbacStore.can('release:request.approve'));
const canReject = computed(() => rbacStore.can('release:request.reject'));
const canExecute = computed(() => rbacStore.can('release:execute'));
const canPause = computed(() => rbacStore.can('release:pause'));
const canResume = computed(() => rbacStore.can('release:resume'));
const canRollback = computed(() => rbacStore.can('release:rollback'));
const canReview = computed(
  () =>
    !!request.value?.approvals.some(
      (a) => a.reviewer_id === auth.user?.id && a.decision === 'pending'
    )
);

const isLiveExecution = computed(() =>
  ['preparing', 'waiting_start', 'rolling_out', 'paused', 'rollback_in_progress'].includes(
    execution.value?.status ?? ''
  )
);

const displayExecutionStatus = computed(() => {
  if (!execution.value) return null;
  const failedInstances = execution.value.summary?.failed_instances ?? 0;
  const pendingInstances = execution.value.summary?.pending_instances ?? 0;
  if (execution.value.status === 'completed' && (failedInstances > 0 || pendingInstances > 0)) {
    return 'failed';
  }
  return execution.value.status;
});

const requestDisplayStatus = computed(() => {
  if (!request.value) return null;
  if (
    displayExecutionStatus.value === 'failed' &&
    ['completed', 'executing'].includes(request.value.status)
  ) {
    return 'failed';
  }
  return request.value.status;
});

const hasExecution = computed(() => execution.value !== null);
const historyEntries = computed(() => [...history.value].reverse());
const canPauseExecution = computed(
  () =>
    !!execution.value &&
    ['preparing', 'waiting_start', 'rolling_out', 'verifying'].includes(execution.value.status)
);
const canResumeExecution = computed(() => execution.value?.status === 'paused');
const executionAttemptsLabel = computed(() =>
  request.value
    ? `${request.value.execution_attempts}/${request.value.max_execution_attempts}`
    : '—'
);
const canStartExecution = computed(
  () =>
    canExecute.value &&
    !!request.value &&
    !request.value.is_closed &&
    request.value.status === 'approved' &&
    !isLiveExecution.value
);
const canRollbackExecution = computed(
  () =>
    !!request.value &&
    !request.value.is_closed &&
    !!execution.value &&
    ['completed', 'failed', 'rollback_failed', 'paused'].includes(
      displayExecutionStatus.value ?? execution.value.status
    )
);
const canRetryExecution = computed(
  () =>
    canExecute.value &&
    !!request.value &&
    !request.value.is_closed &&
    request.value.status === 'failed' &&
    request.value.execution_attempts < request.value.max_execution_attempts &&
    !isLiveExecution.value
);
const showExecuteAction = computed(() => canStartExecution.value || canRetryExecution.value);
const retryLimitReached = computed(
  () =>
    !!request.value &&
    request.value.status === 'failed' &&
    request.value.execution_attempts >= request.value.max_execution_attempts
);

const executionTabDot = computed(() => {
  if (!displayExecutionStatus.value) return null;
  if (displayExecutionStatus.value === 'completed') return 'success';
  if (['failed', 'rollback_failed', 'rollback_in_progress'].includes(displayExecutionStatus.value))
    return 'danger';
  if (isLiveExecution.value) return 'live';
  return null;
});

const approvedCount = computed(
  () => request.value?.approvals.filter((a) => a.decision === 'approved').length ?? 0
);

const approvalProgress = computed(() => {
  const total = request.value?.approvals.length ?? 0;
  const min = request.value?.request_snapshot.min_approvals ?? 0;
  return { approved: approvedCount.value, total, min };
});

const hasDiffChanges = computed(() => {
  const d = request.value?.content_diff;
  if (!d) return false;
  return (
    (d.added_steps?.length ?? 0) > 0 ||
    (d.modified_steps?.length ?? 0) > 0 ||
    (d.removed_steps?.length ?? 0) > 0 ||
    (d.added_groups?.length ?? 0) > 0 ||
    (d.modified_groups?.length ?? 0) > 0 ||
    (d.removed_groups?.length ?? 0) > 0 ||
    (d.added_sub_rules?.length ?? 0) > 0 ||
    (d.modified_sub_rules?.length ?? 0) > 0 ||
    (d.removed_sub_rules?.length ?? 0) > 0 ||
    d.input_schema_changed ||
    d.output_schema_changed ||
    d.tags_changed ||
    d.description_changed
  );
});

const hasSubRuleDependencies = computed(
  () => (request.value?.request_snapshot.sub_rule_dependencies?.length ?? 0) > 0
);

function statusTheme(status: string) {
  if (['approved', 'completed'].includes(status)) return 'success';
  if (['pending_approval', 'executing'].includes(status)) return 'warning';
  if (['rejected', 'failed', 'rollback_failed'].includes(status)) return 'danger';
  return 'default';
}

function instanceTheme(status: string) {
  if (status === 'success' || status === 'completed') return 'success';
  if (['failed', 'rolled_back'].includes(status)) return 'danger';
  if (['scheduled', 'updating', 'dispatching', 'verifying'].includes(status)) return 'warning';
  return 'default';
}

function approvalDecisionTheme(decision: string) {
  if (decision === 'approved') return 'success';
  if (decision === 'rejected') return 'danger';
  return 'default';
}

function formatElapsed(s: number) {
  const m = Math.floor(s / 60);
  return m > 0 ? `${m}m ${s % 60}s` : `${s}s`;
}

const nextBatchCountdownSeconds = computed(() => {
  if (!execution.value?.next_batch_at) return null;
  const diffMs = new Date(execution.value.next_batch_at).getTime() - clockNow.value;
  if (!isLiveExecution.value || diffMs <= 0) return null;
  return Math.ceil(diffMs / 1000);
});
const showNextBatchWindow = computed(
  () =>
    !!execution.value?.next_batch_at &&
    isLiveExecution.value &&
    new Date(execution.value.next_batch_at).getTime() > clockNow.value
);

function formatDatetime(iso: string | undefined | null) {
  if (!iso) return '—';
  return new Date(iso).toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    year: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

function shortHash(value: string | undefined | null) {
  if (!value) return '—';
  return value.length > 12 ? `${value.slice(0, 12)}…` : value;
}

function historyScopeTheme(scope: string) {
  if (scope === 'rollback') return 'danger';
  if (scope === 'execution' || scope === 'batch') return 'warning';
  // Also holds rejections, so not a green light.
  if (scope === 'approval') return 'primary';
  return 'default';
}

function formatHistoryActor(entry: ReleaseRequestHistoryEntry) {
  return entry.actor_name || entry.actor_email || entry.actor_id || t('releaseCenter.systemActor');
}

function formatHistoryStatus(entry: ReleaseRequestHistoryEntry) {
  if (!entry.from_status && !entry.to_status) return null;
  return `${entry.from_status || '—'} → ${entry.to_status || '—'}`;
}

function formatHistoryAction(action: string) {
  const key = `releaseCenter.historyActionMap.${action}`;
  const translated = t(key);
  return translated === key ? action : translated;
}

function formatHistoryValue(value: unknown) {
  if (value === null || value === undefined || value === '') return '—';
  if (Array.isArray(value)) return value.join(', ');
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

function getHistoryDetailPairs(entry: ReleaseRequestHistoryEntry) {
  const detail = entry.detail || {};
  const pairs: Array<{ label: string; value: string }> = [];
  const push = (label: string, value: unknown) => {
    if (value === null || value === undefined || value === '') return;
    pairs.push({ label, value: formatHistoryValue(value) });
  };

  push(t('releaseCenter.historyField.reason'), detail.reason);
  push(t('releaseCenter.historyField.ruleset'), detail.ruleset_name);
  push(t('releaseCenter.historyField.version'), detail.version);
  push(
    t('releaseCenter.historyField.environment'),
    detail.environment_name ?? detail.environment_id
  );
  push(t('releaseCenter.historyField.policy'), detail.policy_name ?? detail.policy_id);
  push(t('releaseCenter.historyField.batch'), detail.batch_index);
  push(t('releaseCenter.historyField.totalBatches'), detail.total_batches);
  push(t('releaseCenter.historyField.instance'), detail.instance_name);
  push(t('releaseCenter.historyField.targetInstance'), detail.target_instance_id);
  push(t('releaseCenter.historyField.rollbackVersion'), detail.rollback_version);
  push(t('releaseCenter.historyField.message'), detail.message);
  push(t('releaseCenter.historyField.error'), detail.error);
  push(t('releaseCenter.historyField.nextBatchAt'), detail.next_batch_at);
  push(
    t('releaseCenter.historyField.waitSeconds'),
    detail.wait_seconds ?? detail.remaining_wait_seconds
  );

  return pairs;
}

function getHistoryHeadline(entry: ReleaseRequestHistoryEntry) {
  const detail = entry.detail || {};
  if (detail.instance_name) {
    return `${formatHistoryAction(entry.action)} · ${formatHistoryValue(detail.instance_name)}`;
  }
  if (detail.batch_index) {
    return `${formatHistoryAction(entry.action)} · Batch ${formatHistoryValue(detail.batch_index)}`;
  }
  if (detail.version) {
    return `${formatHistoryAction(entry.action)} · v${formatHistoryValue(detail.version)}`;
  }
  return formatHistoryAction(entry.action);
}

function prettyHistoryDetail(detail: Record<string, unknown>) {
  return JSON.stringify(detail, null, 2);
}

async function loadHistory() {
  if (!auth.token) return;
  history.value = await releaseApi.getRequestHistory(
    auth.token,
    route.params.orgId as string,
    route.params.projectId as string,
    route.params.releaseId as string
  );
}

function startClock() {
  if (!execution.value?.started_at) return;
  const t0 = new Date(execution.value.started_at).getTime();
  clockTimer = setInterval(() => {
    clockNow.value = Date.now();
    elapsedSeconds.value = Math.floor((Date.now() - t0) / 1000);
  }, 1000);
}

function stopClock() {
  if (clockTimer) {
    clearInterval(clockTimer);
    clockTimer = null;
  }
}

function startPolling() {
  if (pollTimer) return;
  pollTimer = setInterval(async () => {
    if (!auth.token || !request.value) return;
    try {
      const [ex, latestHistory] = await Promise.all([
        releaseApi.getRequestExecution(
          auth.token,
          route.params.orgId as string,
          route.params.projectId as string,
          request.value.id
        ),
        releaseApi.getRequestHistory(
          auth.token,
          route.params.orgId as string,
          route.params.projectId as string,
          request.value.id
        ),
      ]);
      execution.value = ex;
      history.value = latestHistory;
      if (ex && !isLiveExecution.value) {
        stopPolling();
        stopClock();
        if (ex.started_at)
          elapsedSeconds.value = Math.floor(
            (Date.now() - new Date(ex.started_at).getTime()) / 1000
          );
        request.value = await releaseApi.getRequest(
          auth.token,
          route.params.orgId as string,
          route.params.projectId as string,
          request.value.id
        );
      }
    } catch {
      /* silent */
    }
  }, 2000);
}

function stopPolling() {
  if (pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
}

onMounted(async () => {
  if (!auth.token) return;
  loading.value = true;
  try {
    await Promise.all([
      rbacStore.fetchRoles(route.params.orgId as string),
      rbacStore.fetchMyRoles(route.params.orgId as string),
    ]);
    const [loadedRequest, ex, loadedHistory] = await Promise.all([
      releaseApi.getRequest(
        auth.token,
        route.params.orgId as string,
        route.params.projectId as string,
        route.params.releaseId as string
      ),
      releaseApi.getRequestExecution(
        auth.token,
        route.params.orgId as string,
        route.params.projectId as string,
        route.params.releaseId as string
      ),
      releaseApi.getRequestHistory(
        auth.token,
        route.params.orgId as string,
        route.params.projectId as string,
        route.params.releaseId as string
      ),
    ]);
    request.value = loadedRequest;
    execution.value = ex;
    history.value = loadedHistory;
    clockNow.value = Date.now();
    if (ex?.started_at)
      elapsedSeconds.value = Math.floor((Date.now() - new Date(ex.started_at).getTime()) / 1000);
    if (ex) {
      activeTab.value = 'execution';
    }
    if (isLiveExecution.value) {
      startClock();
      startPolling();
    }
  } catch (e: any) {
    MessagePlugin.error(e.message || t('common.loadFailed'));
  } finally {
    loading.value = false;
  }
});

onUnmounted(() => {
  stopPolling();
  stopClock();
});

function openReview(mode: 'approve' | 'reject') {
  reviewDialog.value = { visible: true, mode, comment: '' };
}

async function submitReview() {
  if (!auth.token || !request.value) return;
  reviewLoading.value = true;
  try {
    request.value =
      reviewDialog.value.mode === 'approve'
        ? await releaseApi.approveRequest(
            auth.token,
            route.params.orgId as string,
            route.params.projectId as string,
            request.value.id,
            { comment: reviewDialog.value.comment || undefined }
          )
        : await releaseApi.rejectRequest(
            auth.token,
            route.params.orgId as string,
            route.params.projectId as string,
            request.value.id,
            { comment: reviewDialog.value.comment || undefined }
          );
    await loadHistory();
    reviewDialog.value.visible = false;
    MessagePlugin.success(
      reviewDialog.value.mode === 'approve'
        ? t('releaseCenter.requestApproved')
        : t('releaseCenter.requestRejected')
    );
  } catch (e: any) {
    MessagePlugin.error(e.message || t('common.saveFailed'));
  } finally {
    reviewLoading.value = false;
  }
}

async function executeRelease() {
  if (!auth.token || !request.value) return;
  const isRetry = canRetryExecution.value;
  executeLoading.value = true;
  try {
    const ex = await releaseApi.executeRequest(
      auth.token,
      route.params.orgId as string,
      route.params.projectId as string,
      request.value.id
    );
    execution.value = ex;
    elapsedSeconds.value = 0;
    activeTab.value = 'execution';
    request.value = await releaseApi.getRequest(
      auth.token,
      route.params.orgId as string,
      route.params.projectId as string,
      request.value.id
    );
    await loadHistory();
    startClock();
    startPolling();
    MessagePlugin.success(
      t(isRetry ? 'releaseCenter.executionRetried' : 'releaseCenter.executionStarted')
    );
  } catch (e: any) {
    MessagePlugin.error(e.message || t('releaseCenter.executionStartFailed'));
  } finally {
    executeLoading.value = false;
  }
}

async function controlExecution(action: 'pause' | 'resume' | 'rollback') {
  if (!auth.token || !request.value) return;

  if (action === 'rollback') {
    const release = request.value;
    const dlg = DialogPlugin.confirm({
      header: t('releaseCenter.rollbackDialog'),
      body: t('releaseCenter.rollbackConfirm', {
        title: release.title,
        version: release.rollback_version || release.version_diff.rollback_version || '—',
      }),
      confirmBtn: { content: t('releaseCenter.rollbackConfirmBtn'), theme: 'danger' },
      cancelBtn: t('common.cancel'),
      onConfirm: async () => {
        dlg.hide();
        await doControlExecution('rollback');
      },
    });
    return;
  }

  await doControlExecution(action);
}

async function doControlExecution(action: 'pause' | 'resume' | 'rollback') {
  if (!auth.token || !request.value) return;
  controlLoading.value = action;
  try {
    const ex =
      action === 'pause'
        ? await releaseApi.pauseExecution(
            auth.token,
            route.params.orgId as string,
            route.params.projectId as string,
            request.value.id
          )
        : action === 'resume'
          ? await releaseApi.resumeExecution(
              auth.token,
              route.params.orgId as string,
              route.params.projectId as string,
              request.value.id
            )
          : await releaseApi.rollbackExecution(
              auth.token,
              route.params.orgId as string,
              route.params.projectId as string,
              request.value.id
            );
    execution.value = ex;
    request.value = await releaseApi.getRequest(
      auth.token,
      route.params.orgId as string,
      route.params.projectId as string,
      request.value.id
    );
    await loadHistory();
    if (action === 'pause') {
      stopClock();
      stopPolling();
    } else if (action === 'resume') {
      startClock();
      startPolling();
    } else if (action === 'rollback') {
      activeTab.value = 'execution';
      if (isLiveExecution.value) {
        startClock();
        startPolling();
      } else {
        stopClock();
        stopPolling();
      }
    }
    MessagePlugin.success(t(`releaseCenter.${action}ActionSuccess`));
  } catch (e: any) {
    MessagePlugin.error(e.message || t(`releaseCenter.${action}ActionFailed`));
  } finally {
    controlLoading.value = null;
  }
}
</script>

<template>
  <div class="view-page">
    <StudioPageHeader
      :title="request?.title || t('releaseCenter.requestDetailTitle')"
      :subtitle="
        request
          ? `${request.ruleset_name} · ${request.environment_name} · v${request.version}`
          : t('releaseCenter.requestDetailSubtitle')
      "
    >
      <template #actions>
        <t-button
          variant="outline"
          @click="router.push({ name: 'project-release-requests', params: route.params })"
        >
          {{ t('releaseCenter.backToRequests') }}
        </t-button>
        <template v-if="request?.status === 'pending_approval' && canReview">
          <t-button v-if="canReject" variant="outline" theme="danger" @click="openReview('reject')">
            {{ t('releaseCenter.rejectAction') }}
          </t-button>
          <t-button v-if="canApprove" theme="primary" @click="openReview('approve')">
            {{ t('releaseCenter.approveAction') }}
          </t-button>
        </template>
        <t-button
          v-if="showExecuteAction"
          theme="primary"
          :loading="executeLoading"
          @click="executeRelease"
        >
          {{ t(canRetryExecution ? 'releaseCenter.retryAction' : 'releaseCenter.executeAction') }}
        </t-button>
        <t-button
          v-if="canPause && canPauseExecution"
          variant="outline"
          :loading="controlLoading === 'pause'"
          @click="controlExecution('pause')"
        >
          {{ t('releaseCenter.pauseAction') }}
        </t-button>
        <t-button
          v-if="canResume && canResumeExecution"
          theme="primary"
          variant="outline"
          :loading="controlLoading === 'resume'"
          @click="controlExecution('resume')"
        >
          {{ t('releaseCenter.resumeAction') }}
        </t-button>
        <t-button
          v-if="canRollback && canRollbackExecution"
          variant="outline"
          theme="danger"
          :loading="controlLoading === 'rollback'"
          @click="controlExecution('rollback')"
        >
          {{ t('releaseCenter.rollbackAction') }}
        </t-button>
      </template>
    </StudioPageHeader>

    <ReleaseNav />

    <div v-if="loading" class="skeleton-list">
      <t-skeleton
        theme="paragraph"
        animation="gradient"
        :row-col="[{ width: '40%' }, { width: '100%' }, { width: '80%' }]"
      />
    </div>

    <template v-else-if="request">
      <!-- Status + version strip -->
      <t-card :bordered="false" class="strip-card">
        <div class="strip">
          <t-tag :theme="statusTheme(requestDisplayStatus || request.status)" variant="light">
            {{ t(`releaseCenter.statusMap.${requestDisplayStatus || request.status}`) }}
          </t-tag>
          <t-tag v-if="request.is_closed" theme="default" variant="light">
            {{ t('releaseCenter.requestClosed') }}
          </t-tag>
          <div class="strip-divider" />
          <div class="strip-item">
            <span>{{ t('releaseCenter.currentVersion') }}</span>
            <strong>{{ request.version_diff.from_version || 'Unreleased' }}</strong>
          </div>
          <span class="strip-arrow">→</span>
          <div class="strip-item">
            <span>{{ t('releaseCenter.targetVersion') }}</span>
            <strong>v{{ request.version_diff.to_version }}</strong>
          </div>
          <div class="strip-divider" />
          <div class="strip-item">
            <span>{{ t('releaseCenter.rollbackBaseline') }}</span>
            <strong>{{
              request.version_diff.rollback_version || request.rollback_version || '—'
            }}</strong>
          </div>
          <div class="strip-item">
            <span>{{ t('releaseCenter.rolloutStrategy') }}</span>
            <strong>{{
              labelRolloutStrategy(
                request.request_snapshot.rollout_strategy || request.rollout_strategy
              )
            }}</strong>
          </div>
          <div class="strip-divider" />
          <div class="strip-item">
            <span>{{ t('releaseCenter.createdAt') }}</span>
            <strong>{{ formatDatetime(request.created_at) }}</strong>
          </div>
          <div class="strip-item">
            <span>{{ t('releaseCenter.executionAttempts') }}</span>
            <strong>{{ executionAttemptsLabel }}</strong>
          </div>
        </div>
      </t-card>

      <!-- Tabs -->
      <t-tabs v-model="activeTab" class="detail-tabs">
        <!-- ── Overview ─────────────────────────────────────────────────── -->
        <t-tab-panel value="overview" :label="t('releaseCenter.tabOverview')">
          <div class="panel">
            <!-- Request info -->
            <t-card :bordered="false">
              <div class="card-section-title">{{ t('releaseCenter.requestInfo') }}</div>
              <div class="kv-grid kv-grid--3">
                <div class="kv">
                  <span>{{ t('releaseCenter.requesterLabel') }}</span>
                  <strong>{{
                    request.created_by_name ||
                    request.request_snapshot.requester_name ||
                    request.created_by
                  }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.requesterEmail') }}</span>
                  <strong>{{
                    request.created_by_email || request.request_snapshot.requester_email || '—'
                  }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.policyField') }}</span>
                  <strong>{{ request.request_snapshot.policy_name || '—' }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.affectedInstances') }}</span>
                  <strong>{{
                    request.request_snapshot.affected_instance_count ??
                    request.affected_instance_count
                  }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.environmentField') }}</span>
                  <strong>{{
                    request.request_snapshot.environment_name || request.environment_name || '—'
                  }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.createdAt') }}</span>
                  <strong>{{ formatDatetime(request.created_at) }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.executionAttempts') }}</span>
                  <strong>{{ executionAttemptsLabel }}</strong>
                </div>
                <div class="kv">
                  <span>{{ t('releaseCenter.requestLifecycle') }}</span>
                  <strong>{{
                    request.is_closed
                      ? t('releaseCenter.requestLifecycleClosed')
                      : t('releaseCenter.requestLifecycleOpen')
                  }}</strong>
                </div>
              </div>
              <t-alert
                v-if="request.is_closed || retryLimitReached"
                theme="warning"
                variant="light"
                :message="
                  request.is_closed
                    ? t('releaseCenter.requestClosedHint')
                    : t('releaseCenter.retryLimitReachedHint', {
                        count: request.max_execution_attempts,
                      })
                "
              />
            </t-card>

            <!-- Change summary + release note -->
            <t-card v-if="request.change_summary || request.release_note" :bordered="false">
              <div class="text-sections">
                <div v-if="request.change_summary" class="text-block">
                  <div class="text-block-label">{{ t('releaseCenter.summaryField') }}</div>
                  <div class="text-block-body">{{ request.change_summary }}</div>
                </div>
                <div
                  v-if="request.release_note"
                  class="text-block"
                  :class="{ 'text-block--bordered': request.change_summary }"
                >
                  <div class="text-block-label">{{ t('publish.releaseNote') }}</div>
                  <div class="text-block-body">{{ request.release_note }}</div>
                </div>
              </div>
            </t-card>

            <!-- Rollout + rollback policy -->
            <div class="two-col">
              <t-card :bordered="false">
                <div class="card-section-title">
                  {{ t('releaseCenter.rolloutStrategyDetails') }}
                </div>
                <div class="kv-grid kv-grid--2">
                  <div class="kv">
                    <span>{{ t('releaseCenter.rolloutStrategy') }}</span>
                    <strong>{{
                      labelRolloutStrategy(
                        request.request_snapshot.rollout_strategy || request.rollout_strategy
                      )
                    }}</strong>
                  </div>
                  <div v-if="request.request_snapshot.rollout_strategy?.batch_size" class="kv">
                    <span>{{ t('releaseCenter.batchSizeField') }}</span>
                    <strong>{{ request.request_snapshot.rollout_strategy.batch_size }}</strong>
                  </div>
                  <div
                    v-if="request.request_snapshot.rollout_strategy?.batch_interval_seconds"
                    class="kv"
                  >
                    <span>{{ t('releaseCenter.batchIntervalField') }}</span>
                    <strong
                      >{{
                        request.request_snapshot.rollout_strategy.batch_interval_seconds
                      }}s</strong
                    >
                  </div>
                  <div
                    v-if="request.request_snapshot.rollout_strategy?.pause_on_error_rate"
                    class="kv"
                  >
                    <span>{{ t('releaseCenter.pauseOnErrorRate') }}</span>
                    <strong
                      >{{
                        (
                          request.request_snapshot.rollout_strategy.pause_on_error_rate * 100
                        ).toFixed(0)
                      }}%</strong
                    >
                  </div>
                </div>
              </t-card>

              <t-card :bordered="false">
                <div class="card-section-title">{{ t('releaseCenter.rollbackPolicyDetails') }}</div>
                <div class="kv-grid kv-grid--2">
                  <div class="kv">
                    <span>{{ t('releaseCenter.autoRollback') }}</span>
                    <strong>{{
                      request.request_snapshot.rollback_policy?.auto_rollback
                        ? t('common.enabled')
                        : t('common.disabled')
                    }}</strong>
                  </div>
                  <div class="kv">
                    <span>{{ t('releaseCenter.maxFailedInstancesField') }}</span>
                    <strong>{{
                      request.request_snapshot.rollback_policy?.max_failed_instances ?? '—'
                    }}</strong>
                  </div>
                  <div v-if="request.request_snapshot.rollback_policy?.metric_guard" class="kv">
                    <span>{{ t('releaseCenter.metricGuard') }}</span>
                    <strong>{{ request.request_snapshot.rollback_policy.metric_guard }}</strong>
                  </div>
                  <div class="kv">
                    <span>{{ t('releaseCenter.rollbackBaseline') }}</span>
                    <strong>{{ request.rollback_version || '—' }}</strong>
                  </div>
                </div>
              </t-card>
            </div>

            <t-card v-if="hasSubRuleDependencies" :bordered="false">
              <div class="card-section-title">{{ t('releaseCenter.subRuleDependencies') }}</div>
              <div class="sub-rule-dependency-list">
                <article
                  v-for="dependency in request.request_snapshot.sub_rule_dependencies"
                  :key="`${dependency.asset_id}:${dependency.name}`"
                  class="sub-rule-dependency"
                >
                  <div class="sub-rule-dependency__head">
                    <div>
                      <div class="sub-rule-dependency__title">
                        {{ dependency.display_name || dependency.name }}
                      </div>
                      <div class="sub-rule-dependency__name">{{ dependency.name }}</div>
                    </div>
                    <t-tag size="small" variant="light" theme="primary">
                      {{
                        dependency.scope === 'project'
                          ? t('subRules.scopeProject')
                          : t('subRules.scopeOrg')
                      }}
                    </t-tag>
                  </div>
                  <div class="sub-rule-dependency__meta">
                    <span class="sub-rule-pill">
                      {{ t('releaseCenter.subRuleDraftSeq') }}
                      <strong>#{{ dependency.draft_seq }}</strong>
                    </span>
                    <span class="sub-rule-pill">
                      {{ t('releaseCenter.subRuleAssetId') }} <code>{{ dependency.asset_id }}</code>
                    </span>
                    <span class="sub-rule-pill">
                      {{ t('releaseCenter.subRuleSnapshotHash') }}
                      <code :title="dependency.content_hash">{{
                        shortHash(dependency.content_hash)
                      }}</code>
                    </span>
                  </div>
                </article>
              </div>
            </t-card>
          </div>
        </t-tab-panel>

        <!-- ── Approval ─────────────────────────────────────────────────── -->
        <t-tab-panel value="approval" :label="t('releaseCenter.tabApproval')">
          <div class="panel">
            <!-- Progress summary -->
            <t-card :bordered="false" class="approval-summary-card">
              <div class="approval-summary">
                <div class="approval-progress-text">
                  <span class="approval-count">{{ approvalProgress.approved }}</span>
                  <span class="approval-sep">/</span>
                  <span class="approval-total">{{
                    approvalProgress.min || approvalProgress.total
                  }}</span>
                  <span class="approval-label">{{ t('releaseCenter.approvalsRequired') }}</span>
                </div>
                <t-progress
                  :percentage="
                    approvalProgress.min
                      ? Math.min(
                          100,
                          Math.round((approvalProgress.approved / approvalProgress.min) * 100)
                        )
                      : approvalProgress.total > 0
                        ? Math.round((approvalProgress.approved / approvalProgress.total) * 100)
                        : 0
                  "
                  :status="
                    requestDisplayStatus === 'approved' || requestDisplayStatus === 'completed'
                      ? 'success'
                      : requestDisplayStatus === 'rejected' || requestDisplayStatus === 'failed'
                        ? 'error'
                        : undefined
                  "
                  theme="line"
                  style="flex: 1; min-width: 160px"
                />
                <div class="approval-meta-pills">
                  <span class="meta-pill">
                    {{ t('releaseCenter.minApprovals') }}:
                    <strong>{{
                      request.request_snapshot.min_approvals ?? approvalProgress.total
                    }}</strong>
                  </span>
                  <span class="meta-pill">
                    {{ t('releaseCenter.policyField') }}:
                    <strong>{{ request.request_snapshot.policy_name || '—' }}</strong>
                  </span>
                </div>
              </div>
            </t-card>

            <!-- My pending action -->
            <t-card
              v-if="canReview && request.status === 'pending_approval'"
              :bordered="false"
              class="my-action-card"
            >
              <div class="my-action">
                <div class="my-action-text">
                  <div class="my-action-title">{{ t('releaseCenter.awaitingYourReview') }}</div>
                  <div class="my-action-sub">{{ t('releaseCenter.awaitingYourReviewSub') }}</div>
                </div>
                <div class="my-action-btns">
                  <t-button
                    v-if="canReject"
                    variant="outline"
                    theme="danger"
                    @click="openReview('reject')"
                  >
                    {{ t('releaseCenter.rejectAction') }}
                  </t-button>
                  <t-button v-if="canApprove" theme="primary" @click="openReview('approve')">
                    {{ t('releaseCenter.approveAction') }}
                  </t-button>
                </div>
              </div>
            </t-card>

            <!-- Approval chain -->
            <t-card :bordered="false">
              <div class="card-section-title">{{ t('releaseCenter.approvalChain') }}</div>
              <div class="approval-chain">
                <div
                  v-for="approval in request.approvals"
                  :key="approval.id"
                  class="approval-row"
                  :class="{
                    'approval-row--mine': approval.reviewer_id === auth.user?.id,
                    'approval-row--pending': approval.decision === 'pending',
                  }"
                >
                  <div class="approval-stage-badge">
                    <span>{{ approval.stage }}</span>
                  </div>
                  <div class="approval-body">
                    <div class="approval-head">
                      <div class="approval-who">
                        <strong>{{ approval.reviewer_name }}</strong>
                        <span v-if="approval.reviewer_email">{{ approval.reviewer_email }}</span>
                        <t-tag
                          v-if="approval.reviewer_id === auth.user?.id"
                          size="small"
                          variant="light"
                          theme="primary"
                        >
                          {{ t('releaseCenter.you') }}
                        </t-tag>
                      </div>
                      <div class="approval-right">
                        <t-tag
                          size="small"
                          variant="light"
                          :theme="approvalDecisionTheme(approval.decision)"
                        >
                          {{ t(`releaseCenter.approvalMap.${approval.decision}`) }}
                        </t-tag>
                        <span v-if="approval.decided_at" class="approval-time">{{
                          formatDatetime(approval.decided_at)
                        }}</span>
                      </div>
                    </div>
                    <div v-if="approval.comment" class="approval-comment">
                      <t-icon name="chat" size="12px" style="flex-shrink: 0; margin-top: 1px" />
                      <span>{{ approval.comment }}</span>
                    </div>
                  </div>
                </div>
              </div>
            </t-card>
          </div>
        </t-tab-panel>

        <!-- ── Diff ────────────────────────────────────────────────────── -->
        <t-tab-panel value="diff" :label="t('releaseCenter.tabDiff')">
          <div class="panel">
            <!-- Diff header: baseline + counts + schema flags -->
            <t-card :bordered="false">
              <div class="diff-header">
                <div class="diff-stat-row">
                  <div class="diff-stat">
                    <span>{{ t('releaseCenter.diffBaselineVersion') }}</span>
                    <strong>{{
                      request.content_diff.baseline_version ||
                      request.version_diff.from_version ||
                      'Unreleased'
                    }}</strong>
                  </div>
                  <div class="diff-stat-sep" />
                  <div class="diff-stat">
                    <span>{{ t('releaseCenter.diffStepsBefore') }}</span>
                    <strong>{{ request.content_diff.step_count_before }}</strong>
                  </div>
                  <div class="diff-stat-arrow">→</div>
                  <div class="diff-stat">
                    <span>{{ t('releaseCenter.diffStepsAfter') }}</span>
                    <strong
                      :class="{
                        'c-changed':
                          request.content_diff.step_count_after !==
                          request.content_diff.step_count_before,
                      }"
                    >
                      {{ request.content_diff.step_count_after }}
                    </strong>
                  </div>
                  <div class="diff-stat-sep" />
                  <div class="diff-stat">
                    <span>{{ t('releaseCenter.diffGroupsBefore') }}</span>
                    <strong>{{ request.content_diff.group_count_before }}</strong>
                  </div>
                  <div class="diff-stat-arrow">→</div>
                  <div class="diff-stat">
                    <span>{{ t('releaseCenter.diffGroupsAfter') }}</span>
                    <strong
                      :class="{
                        'c-changed':
                          request.content_diff.group_count_after !==
                          request.content_diff.group_count_before,
                      }"
                    >
                      {{ request.content_diff.group_count_after }}
                    </strong>
                  </div>
                </div>
                <div
                  v-if="
                    request.content_diff.input_schema_changed ||
                    request.content_diff.output_schema_changed ||
                    request.content_diff.tags_changed ||
                    request.content_diff.description_changed
                  "
                  class="diff-flags"
                >
                  <t-tag
                    v-if="request.content_diff.input_schema_changed"
                    theme="warning"
                    variant="light"
                    size="small"
                    >{{ t('releaseCenter.diffInputSchemaChanged') }}</t-tag
                  >
                  <t-tag
                    v-if="request.content_diff.output_schema_changed"
                    theme="warning"
                    variant="light"
                    size="small"
                    >{{ t('releaseCenter.diffOutputSchemaChanged') }}</t-tag
                  >
                  <t-tag
                    v-if="request.content_diff.tags_changed"
                    theme="primary"
                    variant="light"
                    size="small"
                    >{{ t('releaseCenter.diffTagsChanged') }}</t-tag
                  >
                  <t-tag
                    v-if="request.content_diff.description_changed"
                    theme="primary"
                    variant="light"
                    size="small"
                    >{{ t('releaseCenter.diffDescriptionChanged') }}</t-tag
                  >
                </div>
              </div>
            </t-card>

            <!-- No changes -->
            <t-card v-if="!hasDiffChanges" :bordered="false">
              <p class="diff-empty-center">{{ t('releaseCenter.diffNothingChanged') }}</p>
            </t-card>

            <!-- Step changes -->
            <template
              v-if="
                (request.content_diff.added_steps?.length ?? 0) > 0 ||
                (request.content_diff.modified_steps?.length ?? 0) > 0 ||
                (request.content_diff.removed_steps?.length ?? 0) > 0
              "
            >
              <div class="diff-columns">
                <t-card :bordered="false">
                  <div class="diff-col-head added">
                    <span class="diff-col-sign">+</span>
                    <span>{{ t('releaseCenter.diffAddedSteps') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.added_steps?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.added_steps?.length" class="diff-item-list">
                    <div
                      v-for="item in request.content_diff.added_steps"
                      :key="item.id"
                      class="diff-item diff-item--added"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.step_type">{{ item.step_type }}</span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head modified">
                    <span class="diff-col-sign">~</span>
                    <span>{{ t('releaseCenter.diffModifiedSteps') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.modified_steps?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.modified_steps?.length" class="diff-item-list">
                    <div
                      v-for="item in request.content_diff.modified_steps"
                      :key="item.id"
                      class="diff-item diff-item--modified"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.step_type">{{ item.step_type }}</span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head removed">
                    <span class="diff-col-sign">-</span>
                    <span>{{ t('releaseCenter.diffRemovedSteps') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.removed_steps?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.removed_steps?.length" class="diff-item-list">
                    <div
                      v-for="item in request.content_diff.removed_steps"
                      :key="item.id"
                      class="diff-item diff-item--removed"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.step_type">{{ item.step_type }}</span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>
              </div>
            </template>

            <!-- Group changes -->
            <template
              v-if="
                (request.content_diff.added_groups?.length ?? 0) > 0 ||
                (request.content_diff.modified_groups?.length ?? 0) > 0 ||
                (request.content_diff.removed_groups?.length ?? 0) > 0
              "
            >
              <div class="diff-columns">
                <t-card :bordered="false">
                  <div class="diff-col-head added">
                    <span class="diff-col-sign">+</span>
                    <span>{{ t('releaseCenter.diffAddedGroups') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.added_groups?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.added_groups?.length" class="diff-item-list">
                    <div
                      v-for="name in request.content_diff.added_groups"
                      :key="name"
                      class="diff-item diff-item--added"
                    >
                      <strong>{{ name }}</strong>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head modified">
                    <span class="diff-col-sign">~</span>
                    <span>{{ t('releaseCenter.diffModifiedGroups') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.modified_groups?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.modified_groups?.length" class="diff-item-list">
                    <div
                      v-for="name in request.content_diff.modified_groups"
                      :key="name"
                      class="diff-item diff-item--modified"
                    >
                      <strong>{{ name }}</strong>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head removed">
                    <span class="diff-col-sign">-</span>
                    <span>{{ t('releaseCenter.diffRemovedGroups') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.removed_groups?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.removed_groups?.length" class="diff-item-list">
                    <div
                      v-for="name in request.content_diff.removed_groups"
                      :key="name"
                      class="diff-item diff-item--removed"
                    >
                      <strong>{{ name }}</strong>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>
              </div>
            </template>

            <template
              v-if="
                (request.content_diff.added_sub_rules?.length ?? 0) > 0 ||
                (request.content_diff.modified_sub_rules?.length ?? 0) > 0 ||
                (request.content_diff.removed_sub_rules?.length ?? 0) > 0
              "
            >
              <div class="diff-columns">
                <t-card :bordered="false">
                  <div class="diff-col-head added">
                    <span class="diff-col-sign">+</span>
                    <span>{{ t('releaseCenter.diffAddedSubRules') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.added_sub_rules?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.added_sub_rules?.length" class="diff-item-list">
                    <div
                      v-for="item in request.content_diff.added_sub_rules"
                      :key="item.name"
                      class="diff-item diff-item--added diff-item--subrule"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.step_count !== undefined && item.step_count !== null">
                        {{ item.step_count }} steps
                      </span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head modified">
                    <span class="diff-col-sign">~</span>
                    <span>{{ t('releaseCenter.diffModifiedSubRules') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.modified_sub_rules?.length ?? 0
                    }}</span>
                  </div>
                  <div
                    v-if="request.content_diff.modified_sub_rules?.length"
                    class="diff-item-list"
                  >
                    <div
                      v-for="item in request.content_diff.modified_sub_rules"
                      :key="item.name"
                      class="diff-item diff-item--modified diff-item--subrule"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.content_hash" :title="item.content_hash">
                        {{ shortHash(item.content_hash) }}
                      </span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>

                <t-card :bordered="false">
                  <div class="diff-col-head removed">
                    <span class="diff-col-sign">-</span>
                    <span>{{ t('releaseCenter.diffRemovedSubRules') }}</span>
                    <span class="diff-col-count">{{
                      request.content_diff.removed_sub_rules?.length ?? 0
                    }}</span>
                  </div>
                  <div v-if="request.content_diff.removed_sub_rules?.length" class="diff-item-list">
                    <div
                      v-for="item in request.content_diff.removed_sub_rules"
                      :key="item.name"
                      class="diff-item diff-item--removed diff-item--subrule"
                    >
                      <strong>{{ item.name }}</strong>
                      <span v-if="item.step_count !== undefined && item.step_count !== null">
                        {{ item.step_count }} steps
                      </span>
                    </div>
                  </div>
                  <p v-else class="diff-empty">{{ t('releaseCenter.diffEmpty') }}</p>
                </t-card>
              </div>
            </template>
          </div>
        </t-tab-panel>

        <!-- ── Execution ─────────────────────────────────────────────── -->
        <t-tab-panel value="execution" :disabled="!hasExecution">
          <template #label>
            <span class="exec-tab-label">
              {{ t('releaseCenter.tabExecution') }}
              <span
                v-if="executionTabDot"
                class="exec-dot"
                :class="`exec-dot--${executionTabDot}`"
              />
            </span>
          </template>

          <div class="panel">
            <template v-if="execution">
              <t-card
                v-if="displayExecutionStatus === 'completed'"
                :bordered="false"
                class="banner-card banner-card--success"
              >
                ✓ {{ t('releaseCenter.executionCompleted') }}
              </t-card>
              <t-card
                v-else-if="displayExecutionStatus === 'rollback_failed'"
                :bordered="false"
                class="banner-card banner-card--danger"
              >
                ✗ {{ t('releaseCenter.executionRollbackFailed') }}
              </t-card>
              <t-card
                v-else-if="displayExecutionStatus === 'failed'"
                :bordered="false"
                class="banner-card banner-card--danger"
              >
                ✗ {{ t('releaseCenter.executionFailed') }}
              </t-card>
              <t-card
                v-else-if="displayExecutionStatus === 'rollback_in_progress'"
                :bordered="false"
                class="banner-card banner-card--warning"
              >
                ↩ {{ t('releaseCenter.executionRolledBack') }}
              </t-card>

              <t-card :bordered="false">
                <div class="exec-stats">
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.status') }}</span>
                    <t-tag
                      :theme="instanceTheme(displayExecutionStatus || execution.status)"
                      variant="light"
                      size="small"
                    >
                      {{
                        t(
                          `releaseCenter.executionStatusMap.${
                            displayExecutionStatus || execution.status
                          }`
                        )
                      }}
                      <span v-if="isLiveExecution" class="live-dot" />
                    </t-tag>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.elapsedTime') }}</span>
                    <strong>{{ formatElapsed(elapsedSeconds) }}</strong>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.batchLabel') }}</span>
                    <strong>{{ execution.current_batch }} / {{ execution.total_batches }}</strong>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.succeeded') }}</span>
                    <strong class="c-success">{{
                      execution.summary?.succeeded_instances ?? 0
                    }}</strong>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.pending') }}</span>
                    <strong>{{ execution.summary?.pending_instances ?? 0 }}</strong>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.failed') }}</span>
                    <strong class="c-danger">{{ execution.summary?.failed_instances ?? 0 }}</strong>
                  </div>
                  <div class="exec-stat">
                    <span>{{ t('releaseCenter.startedAt') }}</span>
                    <strong>{{ formatDatetime(execution.started_at) }}</strong>
                  </div>
                  <div v-if="showNextBatchWindow" class="exec-stat">
                    <span>{{ t('releaseCenter.nextBatchAt') }}</span>
                    <strong>{{ formatDatetime(execution.next_batch_at) }}</strong>
                  </div>
                  <div v-if="nextBatchCountdownSeconds !== null" class="exec-stat">
                    <span>{{ t('releaseCenter.countdown') }}</span>
                    <strong>{{ formatElapsed(nextBatchCountdownSeconds) }}</strong>
                  </div>
                </div>
                <t-progress
                  v-if="execution.total_batches > 0"
                  :percentage="
                    Math.round((execution.current_batch / execution.total_batches) * 100)
                  "
                  :status="
                    displayExecutionStatus === 'completed'
                      ? 'success'
                      : displayExecutionStatus === 'failed' ||
                          displayExecutionStatus === 'rollback_failed'
                        ? 'error'
                        : 'active'
                  "
                  style="margin-top: 16px"
                />
              </t-card>

              <t-card v-if="execution.instances.length" :bordered="false">
                <table class="instance-table">
                  <thead>
                    <tr>
                      <th>{{ t('releaseCenter.instanceName') }}</th>
                      <th>{{ t('releaseCenter.zone') }}</th>
                      <th>{{ t('releaseCenter.batchIndex') }}</th>
                      <th>{{ t('releaseCenter.currentVersion') }}</th>
                      <th>{{ t('releaseCenter.targetVersion') }}</th>
                      <th>{{ t('releaseCenter.scheduledAt') }}</th>
                      <th>{{ t('releaseCenter.status') }}</th>
                      <th>{{ t('releaseCenter.message') }}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr v-for="inst in execution.instances" :key="inst.id">
                      <td class="td-name">{{ inst.instance_name }}</td>
                      <td class="td-secondary">{{ inst.zone || '—' }}</td>
                      <td class="td-mono">{{ inst.batch_index }}</td>
                      <td class="td-mono">{{ inst.current_version || '—' }}</td>
                      <td class="td-mono">{{ inst.target_version }}</td>
                      <td class="td-secondary">{{ formatDatetime(inst.scheduled_at) }}</td>
                      <td>
                        <t-tag :theme="instanceTheme(inst.status)" variant="light" size="small">
                          {{ t(`releaseCenter.instanceStatusMap.${inst.status}`) }}
                        </t-tag>
                      </td>
                      <td class="td-secondary td-msg">{{ inst.message || '—' }}</td>
                    </tr>
                  </tbody>
                </table>
              </t-card>
            </template>
            <t-empty v-else :title="t('releaseCenter.executionEmpty')" />
          </div>
        </t-tab-panel>

        <t-tab-panel value="history" :label="t('releaseCenter.tabHistory')">
          <div class="panel">
            <t-card :bordered="false">
              <div class="card-section-title">{{ t('releaseCenter.operationHistory') }}</div>
              <div v-if="historyEntries.length" class="history-list">
                <div v-for="item in historyEntries" :key="item.id" class="history-item">
                  <div class="history-item__head">
                    <div class="history-item__meta">
                      <span class="history-item__time">{{ formatDatetime(item.created_at) }}</span>
                      <t-tag size="small" variant="light" :theme="historyScopeTheme(item.scope)">
                        {{ item.scope }}
                      </t-tag>
                      <code class="history-item__action">{{ getHistoryHeadline(item) }}</code>
                    </div>
                    <div class="history-item__actor">{{ formatHistoryActor(item) }}</div>
                  </div>
                  <div v-if="formatHistoryStatus(item)" class="history-item__status">
                    {{ t('releaseCenter.statusFlow') }}: {{ formatHistoryStatus(item) }}
                  </div>
                  <div v-if="getHistoryDetailPairs(item).length" class="history-item__grid">
                    <div
                      v-for="pair in getHistoryDetailPairs(item)"
                      :key="`${item.id}-${pair.label}`"
                      class="history-item__cell"
                    >
                      <span class="history-item__label">{{ pair.label }}</span>
                      <strong class="history-item__value">{{ pair.value }}</strong>
                    </div>
                  </div>
                  <details class="history-item__raw">
                    <summary>{{ t('releaseCenter.rawDetail') }}</summary>
                    <pre class="history-item__detail">{{ prettyHistoryDetail(item.detail) }}</pre>
                  </details>
                </div>
              </div>
              <t-empty v-else :title="t('releaseCenter.historyEmpty')" />
            </t-card>
          </div>
        </t-tab-panel>
      </t-tabs>
    </template>

    <t-empty v-else-if="!loading" :title="t('releaseCenter.requestNotFound')" />

    <t-dialog
      v-model:visible="reviewDialog.visible"
      :header="
        reviewDialog.mode === 'approve'
          ? t('releaseCenter.approveAction')
          : t('releaseCenter.rejectAction')
      "
      :footer="false"
      width="520px"
    >
      <t-form label-align="top" :colon="false">
        <t-form-item :label="t('releaseCenter.reviewComment')">
          <t-textarea v-model="reviewDialog.comment" :autosize="{ minRows: 3, maxRows: 5 }" />
        </t-form-item>
        <div v-if="request" class="review-preview">
          <div class="review-preview__title">{{ request.title }}</div>
          <div class="review-preview__meta">
            {{ request.ruleset_name }} · {{ request.environment_name }} · v{{ request.version }}
          </div>
        </div>
      </t-form>
      <div class="dialog-actions">
        <t-button variant="outline" @click="reviewDialog.visible = false">{{
          t('common.cancel')
        }}</t-button>
        <t-button
          :theme="reviewDialog.mode === 'approve' ? 'primary' : 'danger'"
          :loading="reviewLoading"
          @click="submitReview"
        >
          {{
            reviewDialog.mode === 'approve'
              ? t('releaseCenter.approveAction')
              : t('releaseCenter.rejectAction')
          }}
        </t-button>
      </div>
    </t-dialog>
  </div>
</template>

<style scoped>
.view-page {
  padding: 24px 32px 32px;
  height: 100%;
  overflow-y: auto;
}

.history-list {
  display: grid;
  gap: 12px;
}

.history-item {
  border: 1px solid var(--ordo-border-color, rgba(15, 23, 42, 0.08));
  border-radius: var(--ordo-radius-xl);
  padding: 14px 16px;
  background: var(--ordo-bg-secondary);
}

.history-item__head,
.history-item__meta {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.history-item__head {
  justify-content: space-between;
}

.history-item__time,
.history-item__actor,
.history-item__status {
  color: var(--ordo-text-secondary);
  font-size: 12px;
}

.history-item__action {
  font-size: 12px;
  background: var(--ordo-hover-bg);
  padding: 2px 6px;
  border-radius: 999px;
}

.history-item__status {
  margin-top: 8px;
}

.history-item__grid {
  margin-top: 10px;
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
  gap: 10px;
}

.history-item__cell {
  display: grid;
  gap: 4px;
  padding: 10px 12px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-panel);
}

.history-item__label {
  color: var(--ordo-text-secondary);
  font-size: 11px;
}

.history-item__value {
  color: var(--ordo-text-primary);
  font-size: 13px;
  line-height: 1.4;
  word-break: break-word;
}

.history-item__raw {
  margin-top: 10px;
}

.history-item__raw summary {
  cursor: pointer;
  color: var(--ordo-text-secondary);
  font-size: 12px;
}

.history-item__detail {
  margin: 8px 0 0;
  padding: 10px 12px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-primary);
  font-size: 12px;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-word;
}

.skeleton-list {
  display: grid;
  gap: 12px;
}

/* ── strip ─────────────────────────────────────────────────────────────── */
.strip-card :deep(.t-card__body) {
  padding: 12px 16px;
}
.strip-card {
  margin-bottom: 4px;
}
.strip {
  display: flex;
  align-items: center;
  gap: 16px;
  flex-wrap: wrap;
}
.strip-divider {
  width: 1px;
  height: 28px;
  background: var(--ordo-border-color);
  flex-shrink: 0;
}
.strip-item {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.strip-item span {
  font-size: 11px;
  color: var(--ordo-text-secondary);
}
.strip-item strong {
  font-size: 13px;
  color: var(--ordo-text-primary);
  font-family: var(--ordo-font-mono);
  font-weight: 500;
}
.strip-arrow {
  color: var(--ordo-text-tertiary);
  font-weight: 700;
}

/* ── tabs ──────────────────────────────────────────────────────────────── */
.detail-tabs {
  margin-top: 16px;
}
.panel {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding-top: 16px;
}

/* ── shared ────────────────────────────────────────────────────────────── */
.card-section-title {
  font-size: 12px;
  font-weight: 600;
  color: var(--ordo-text-secondary);
  text-transform: uppercase;
  letter-spacing: 0.04em;
  margin-bottom: 14px;
}

.kv-grid {
  display: grid;
  gap: 16px;
}
.kv-grid--2 {
  grid-template-columns: repeat(2, minmax(0, 1fr));
}
.kv-grid--3 {
  grid-template-columns: repeat(3, minmax(0, 1fr));
}
.kv {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.kv span {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}
.kv strong {
  font-size: 14px;
  color: var(--ordo-text-primary);
  font-weight: 500;
}

.two-col {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}

.sub-rule-dependency-list {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
  gap: 12px;
}

.sub-rule-dependency {
  padding: 14px 16px;
  border-radius: var(--ordo-radius-xl);
  border: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-panel);
  display: grid;
  gap: 10px;
}

.sub-rule-dependency__head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}

.sub-rule-dependency__title {
  font-size: 14px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.sub-rule-dependency__name {
  margin-top: 3px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
  font-family: var(--ordo-font-mono);
}

.sub-rule-dependency__meta {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.sub-rule-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 10px;
  border-radius: 999px;
  background: var(--ordo-hover-bg);
  font-size: 11px;
  color: var(--ordo-text-secondary);
}

.sub-rule-pill strong,
.sub-rule-pill code {
  color: var(--ordo-text-primary);
  font-family: var(--ordo-font-mono);
  font-size: 11px;
}

/* ── text blocks ───────────────────────────────────────────────────────── */
.text-sections {
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.text-block {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.text-block--bordered {
  padding-top: 16px;
  border-top: 1px solid var(--ordo-border-color);
}
.text-block-label {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  font-weight: 500;
}
.text-block-body {
  font-size: 14px;
  color: var(--ordo-text-primary);
  line-height: 1.75;
}

/* ── approval ──────────────────────────────────────────────────────────── */
.approval-summary-card :deep(.t-card__body) {
  padding: 16px 20px;
}
.approval-summary {
  display: flex;
  align-items: center;
  gap: 20px;
  flex-wrap: wrap;
}
.approval-progress-text {
  display: flex;
  align-items: baseline;
  gap: 4px;
  flex-shrink: 0;
}
.approval-count {
  font-size: 28px;
  font-weight: 700;
  color: var(--ordo-text-primary);
  font-variant-numeric: tabular-nums;
}
.approval-sep {
  font-size: 20px;
  color: var(--ordo-text-tertiary);
}
.approval-total {
  font-size: 20px;
  color: var(--ordo-text-secondary);
}
.approval-label {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  margin-left: 6px;
}
.approval-meta-pills {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.meta-pill {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  background: var(--ordo-hover-bg);
  padding: 4px 10px;
  border-radius: 999px;
}
.meta-pill strong {
  color: var(--ordo-text-primary);
  font-weight: 500;
}

.my-action-card :deep(.t-card__body) {
  background: var(--ordo-accent-bg);
  padding: 14px 16px;
}
.my-action {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  flex-wrap: wrap;
}
.my-action-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}
.my-action-sub {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  margin-top: 2px;
}
.my-action-btns {
  display: flex;
  gap: 8px;
  flex-shrink: 0;
}

.approval-chain {
  display: flex;
  flex-direction: column;
  gap: 0;
}
.approval-row {
  display: flex;
  align-items: flex-start;
  gap: 14px;
  padding: 14px 0;
  border-bottom: 1px solid var(--ordo-border-color);
}
.approval-row:last-child {
  border-bottom: none;
  padding-bottom: 0;
}
.approval-row--mine {
  background: var(--ordo-accent-bg);
  margin: 0 -16px;
  padding: 14px 16px;
  border-radius: var(--ordo-radius-xl);
}

.approval-stage-badge {
  width: 28px;
  height: 28px;
  border-radius: 50%;
  background: var(--ordo-hover-bg);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 12px;
  font-weight: 600;
  color: var(--ordo-text-secondary);
  flex-shrink: 0;
  margin-top: 2px;
}

.approval-body {
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.approval-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.approval-who {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.approval-who strong {
  font-size: 13px;
  color: var(--ordo-text-primary);
}
.approval-who span {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}
.approval-right {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-shrink: 0;
}
.approval-time {
  font-size: 12px;
  color: var(--ordo-text-tertiary);
  white-space: nowrap;
}
.approval-comment {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
  font-style: italic;
  padding: 8px 10px;
  background: var(--ordo-hover-bg);
  border-radius: var(--ordo-radius-xl);
}

/* ── diff ──────────────────────────────────────────────────────────────── */
.diff-header {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.diff-stat-row {
  display: flex;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
}
.diff-stat {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.diff-stat span {
  font-size: 11px;
  color: var(--ordo-text-secondary);
}
.diff-stat strong {
  font-size: 14px;
  color: var(--ordo-text-primary);
  font-weight: 500;
  font-family: var(--ordo-font-mono);
}
.diff-stat-sep {
  width: 1px;
  height: 28px;
  background: var(--ordo-border-color);
  flex-shrink: 0;
}
.diff-stat-arrow {
  color: var(--ordo-text-tertiary);
  font-weight: 600;
  font-size: 14px;
}
.c-changed {
  color: var(--ordo-accent);
}

.diff-flags {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}

.diff-empty-center {
  text-align: center;
  font-size: 13px;
  color: var(--ordo-text-tertiary);
  margin: 8px 0;
}

.diff-columns {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

.diff-col-head {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-bottom: 12px;
  font-size: 12px;
  font-weight: 600;
}
.diff-col-head.added {
  color: var(--ordo-success);
}
.diff-col-head.modified {
  color: var(--ordo-warning);
}
.diff-col-head.removed {
  color: var(--ordo-error);
}
.diff-col-sign {
  font-size: 14px;
  font-weight: 700;
}
.diff-col-count {
  margin-left: auto;
  font-size: 11px;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-secondary);
  font-weight: 500;
}

.diff-item-list {
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.diff-item {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 8px 10px;
  border-radius: var(--ordo-radius-xl);
  border-left: 3px solid transparent;
}
.diff-item--added {
  background: var(--ordo-success-bg);
  border-left-color: var(--ordo-success);
}
.diff-item--modified {
  background: var(--ordo-warning-bg);
  border-left-color: var(--ordo-warning);
}
.diff-item--removed {
  background: var(--ordo-error-bg);
  border-left-color: var(--ordo-error);
}
.diff-item strong {
  font-size: 13px;
  color: var(--ordo-text-primary);
  font-weight: 500;
}
.diff-item span {
  font-size: 11px;
  color: var(--ordo-text-secondary);
  font-family: var(--ordo-font-mono);
}

.diff-item--subrule span {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.diff-empty {
  font-size: 12px;
  color: var(--ordo-text-tertiary);
  margin: 0;
}

/* ── exec tab label ─────────────────────────────────────────────────────── */
.exec-tab-label {
  display: flex;
  align-items: center;
  gap: 6px;
}
.exec-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  display: inline-block;
}
.exec-dot--success {
  background: var(--ordo-success);
}
.exec-dot--danger {
  background: var(--ordo-error);
}
.exec-dot--live {
  background: var(--ordo-warning);
  animation: blink 1.4s ease-in-out infinite;
}
@keyframes blink {
  0%,
  100% {
    opacity: 1;
  }
  50% {
    opacity: 0.25;
  }
}

/* ── banner cards ───────────────────────────────────────────────────────── */
.banner-card :deep(.t-card__body) {
  padding: 12px 16px;
  font-size: 13px;
  font-weight: 500;
}
.banner-card--success :deep(.t-card__body) {
  color: var(--ordo-success);
  background: var(--ordo-success-bg);
}
.banner-card--danger :deep(.t-card__body) {
  color: var(--ordo-error);
  background: var(--ordo-error-bg);
}
.banner-card--warning :deep(.t-card__body) {
  color: var(--ordo-warning);
  background: var(--ordo-warning-bg);
}

/* ── exec stats ─────────────────────────────────────────────────────────── */
.exec-stats {
  display: flex;
  gap: 28px;
  flex-wrap: wrap;
}
.exec-stat {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.exec-stat span {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}
.exec-stat strong {
  font-size: 20px;
  font-weight: 600;
  color: var(--ordo-text-primary);
  font-variant-numeric: tabular-nums;
}
.c-success {
  color: var(--ordo-success);
}
.c-danger {
  color: var(--ordo-error);
}
.live-dot {
  display: inline-block;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
  margin-left: 4px;
  vertical-align: middle;
  animation: blink 1.4s ease-in-out infinite;
}

/* ── instance table ─────────────────────────────────────────────────────── */
.instance-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
.instance-table th {
  text-align: left;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--ordo-text-secondary);
  padding: 0 12px 10px;
  border-bottom: 1px solid var(--ordo-border-color);
}
.instance-table td {
  padding: 10px 12px;
  border-bottom: 1px solid var(--ordo-border-color);
  vertical-align: middle;
}
.instance-table tbody tr:last-child td {
  border-bottom: none;
}
.td-name {
  font-weight: 500;
  color: var(--ordo-text-primary);
}
.td-secondary {
  color: var(--ordo-text-secondary);
}
.td-mono {
  font-family: var(--ordo-font-mono);
  font-size: 12px;
  color: var(--ordo-text-primary);
}
.td-msg {
  max-width: 200px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* ── dialog ─────────────────────────────────────────────────────────────── */
.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
  padding-top: 12px;
}
.review-preview {
  margin-top: 10px;
  padding: 10px 14px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-hover-bg);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.review-preview__title {
  font-size: 13px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}
.review-preview__meta {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

@media (max-width: 980px) {
  .view-page {
    padding: 16px 20px 32px;
  }
  .kv-grid--3 {
    grid-template-columns: repeat(2, 1fr);
  }
  .diff-columns {
    grid-template-columns: 1fr;
  }
  .two-col {
    grid-template-columns: 1fr;
  }
  .strip {
    gap: 12px;
  }
  .approval-summary {
    flex-direction: column;
    align-items: flex-start;
  }
}
</style>
