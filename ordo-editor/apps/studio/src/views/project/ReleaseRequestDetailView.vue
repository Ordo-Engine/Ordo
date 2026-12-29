<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { DialogPlugin, MessagePlugin } from 'tdesign-vue-next';
import {
  releaseApi,
  rulesetDraftApi,
  unlessForbidden,
  type PlatformApiError,
} from '@/api/platform-client';
import type {
  ReleaseExecution,
  ReleaseRequest,
  ReleaseRequestHistoryEntry,
  RulesetDeployment,
} from '@/api/types';
import LoadFailed from '@/components/release/LoadFailed.vue';
import ReleaseProgress from '@/components/release/ReleaseProgress.vue';
import ReleaseTimeline from '@/components/release/ReleaseTimeline.vue';
import RulesetDiffView from '@/components/release/RulesetDiffView.vue';
import { useRolloutStrategyLabel } from '@/constants/release-center';
import { useAuthStore } from '@/stores/auth';
import { useRbacStore } from '@/stores/rbac';
import { formatDateTime } from '@/utils/date';
import { DEPLOYMENT_LIMIT, releaseBaseline } from '@/utils/release-baseline';
import { executionOutcome, isLive, requestTheme } from '@/utils/release-status';
import { normalizeRuleset } from '@/utils/ruleset';
import { diffConcepts, diffRulesets } from '@/utils/ruleset-diff';

const route = useRoute();
const { t, locale } = useI18n();
const labelRolloutStrategy = useRolloutStrategyLabel();
const auth = useAuthStore();
const rbacStore = useRbacStore();

const orgId = route.params.orgId as string;
const projectId = route.params.projectId as string;
const releaseId = route.params.releaseId as string;
const scope = () => [auth.token!, orgId, projectId, releaseId] as const;

const loading = ref(true);
const loadError = ref<string | null>(null);
const request = ref<ReleaseRequest | null>(null);
const execution = ref<ReleaseExecution | null>(null);
const history = ref<ReleaseRequestHistoryEntry[]>([]);
/** Null when this person may not see them. */
const deployments = ref<RulesetDeployment[] | null>(null);
const activeTab = ref('diff');

// ── Loading ──────────────────────────────────────────────────────────────────

async function refresh() {
  const [nextRequest, nextExecution, nextHistory] = await Promise.all([
    releaseApi.getRequest(...scope()),
    unlessForbidden(releaseApi.getRequestExecution(...scope())),
    releaseApi.getRequestHistory(...scope()),
  ]);
  const { ruleset_name: name } = nextRequest;
  const nextDeployments = await unlessForbidden(
    rulesetDraftApi.listDeployments(auth.token!, orgId, projectId, name, DEPLOYMENT_LIMIT)
  );
  request.value = nextRequest;
  execution.value = nextExecution;
  history.value = nextHistory;
  deployments.value = nextDeployments;
}

async function load() {
  if (!auth.token) return;
  loading.value = true;
  loadError.value = null;
  try {
    // The roles are looked up by user, who may not be known yet after a reload.
    if (!auth.user) await auth.fetchMe();
    await Promise.all([rbacStore.fetchRoles(orgId), rbacStore.fetchMyRoles(orgId), refresh()]);
    if (isLive(execution.value) || execution.value?.status === 'failed') {
      activeTab.value = 'execution';
    }
  } catch (e: any) {
    loadError.value =
      (e as PlatformApiError).status === 404
        ? t('releaseCenter.requestNotFound')
        : e.message || t('common.loadFailed');
  } finally {
    loading.value = false;
  }
}

// Rollouts go on without this page, and others can pause or resume them.
let polling = false;
const poll = setInterval(async () => {
  const running = request.value?.status === 'executing' || isLive(execution.value);
  if (!running || polling || busy.value) return;
  polling = true;
  // A failed attempt is repeated. The shell says when the server is gone.
  await refresh().catch(() => {});
  polling = false;
}, 2000);

onMounted(load);
onUnmounted(() => clearInterval(poll));

// ── What changes ─────────────────────────────────────────────────────────────

const baseline = computed(() =>
  request.value && deployments.value
    ? releaseBaseline(request.value, history.value, deployments.value)
    : null
);
const fromVersion = computed(() =>
  baseline.value
    ? baseline.value.live?.version ?? null
    : request.value?.version_diff.from_version ?? null
);
const diff = computed(() => {
  const target = request.value?.request_snapshot.target_ruleset_snapshot;
  if (!target || !baseline.value) return null;
  const name = request.value!.ruleset_name;
  const live = baseline.value.live?.snapshot;
  return diffRulesets(live ? normalizeRuleset(live, name) : null, normalizeRuleset(target, name));
});
const unknownConcepts = computed(() => baseline.value?.live?.concepts === null);
const concepts = computed(() => {
  const target = request.value?.request_snapshot.concepts;
  if (!target || !baseline.value) return undefined;
  const { live } = baseline.value;
  return diffConcepts(live ? live.concepts ?? null : [], target);
});
/** What to know about the content beside the comparison. */
const notes = computed(() => {
  const r = request.value;
  if (!r) return [];
  const { concepts: fixed, renumbered_from: old } = r.request_snapshot;
  const updated = (r.updates_since_submission ?? []).map((item) => item.name);
  const names = new Intl.ListFormat(locale.value).format(updated);
  const waiting = ['pending_approval', 'approved', 'failed'].includes(r.status);
  return [
    updated.length && t('workbench.updatedSince', { names }),
    old &&
      t('workbench.renumbered', {
        old,
        version: r.version,
        environment: r.environment_name ?? '—',
      }),
    fixed === null && t(waiting ? 'workbench.notFrozenYet' : 'workbench.notFrozen'),
    fixed?.length &&
      unknownConcepts.value &&
      t('workbench.conceptsUnknown', { version: fromVersion.value ?? '' }),
  ].filter(Boolean);
});
/** What the server noted on submission, for when the contents can't be compared. */
const stepNames = computed(() => {
  const noted = request.value?.content_diff;
  if (!noted) return [];
  const rows = (kind: string, items: Array<{ name: string }> = []) =>
    items.map((item) => ({ kind, name: item.name, detail: '' }));
  return [
    ...rows('modified', [...noted.modified_steps, ...(noted.modified_sub_rules ?? [])]),
    ...rows('added', [...noted.added_steps, ...(noted.added_sub_rules ?? [])]),
    ...rows('removed', [...noted.removed_steps, ...(noted.removed_sub_rules ?? [])]),
    ...(noted.concept_changes ?? []).map(({ name, before, after }) => ({
      kind: before === null ? 'added' : after === null ? 'removed' : 'modified',
      name,
      detail: [before, after].filter((expression) => expression !== null).join(' → '),
    })),
  ];
});

// ── State and permissions ────────────────────────────────────────────────────

const status = computed(() => {
  if (!request.value) return null;
  const incomplete = execution.value && executionOutcome(execution.value) === 'failed';
  return incomplete && request.value.status === 'completed' ? 'failed' : request.value.status;
});
const rollbackVersion = computed(
  () => request.value?.version_diff.rollback_version || request.value?.rollback_version || null
);
const canGoBack = computed(
  () =>
    !!rollbackVersion.value &&
    !!baseline.value?.canRollBack &&
    !request.value?.is_closed &&
    status.value !== 'rejected'
);
const can = (permission: string) => rbacStore.can(`release:${permission}`);

const mayReview = computed(
  () =>
    status.value === 'pending_approval' &&
    !!request.value?.approvals.some(
      (a) => a.reviewer_id === auth.user?.id && a.decision === 'pending'
    )
);
const attemptsLeft = computed(
  () => !!request.value && request.value.execution_attempts < request.value.max_execution_attempts
);
const isRetry = computed(() => request.value?.status === 'failed');
const mayExecute = computed(
  () =>
    can('execute') &&
    !!request.value &&
    !request.value.is_closed &&
    !isLive(execution.value) &&
    (request.value.status === 'approved' || (isRetry.value && attemptsLeft.value))
);
const mayPause = computed(
  () =>
    can('pause') &&
    ['preparing', 'waiting_start', 'rolling_out', 'verifying'].includes(
      execution.value?.status ?? ''
    )
);
const mayResume = computed(() => can('resume') && execution.value?.status === 'paused');
const mayRollBack = computed(
  () =>
    can('rollback') &&
    !!request.value &&
    !request.value.is_closed &&
    !!rollbackVersion.value &&
    // Unknown is not a no: the server decides.
    baseline.value?.canRollBack !== false &&
    ['completed', 'failed', 'rollback_failed', 'paused'].includes(execution.value?.status ?? '')
);

// ── Actions ──────────────────────────────────────────────────────────────────

const busy = ref<'review' | 'execute' | 'pause' | 'resume' | 'rollback' | null>(null);

async function act(
  name: NonNullable<typeof busy.value>,
  work: () => Promise<unknown>,
  done: string,
  failed: string
) {
  busy.value = name;
  try {
    await work();
    MessagePlugin.success(done);
  } catch (e: any) {
    MessagePlugin.error(e.message || failed);
    return false;
  } finally {
    // Also after a refusal: somebody else may have been faster.
    await refresh().catch(() => {});
    busy.value = null;
  }
  return true;
}

const review = ref<{ visible: boolean; mode: 'approve' | 'reject'; comment: string }>({
  visible: false,
  mode: 'approve',
  comment: '',
});

function openReview(mode: 'approve' | 'reject') {
  review.value = { visible: true, mode, comment: '' };
}

async function submitReview() {
  const { mode } = review.value;
  const body = { comment: review.value.comment.trim() || undefined };
  await act(
    'review',
    () =>
      mode === 'approve'
        ? releaseApi.approveRequest(...scope(), body)
        : releaseApi.rejectRequest(...scope(), body),
    t(mode === 'approve' ? 'releaseCenter.requestApproved' : 'releaseCenter.requestRejected'),
    t('common.saveFailed')
  );
  // Keep the comment when it can still be sent.
  if (!mayReview.value) review.value.visible = false;
}

function confirmExecute() {
  const release = request.value!;
  const dialog = DialogPlugin.confirm({
    header: t(isRetry.value ? 'releaseCenter.retryAction' : 'releaseCenter.executeAction'),
    body: t('workbench.executeConfirm', {
      name: release.ruleset_name,
      version: release.version,
      environment: release.environment_name ?? '—',
      count: release.affected_instance_count,
    }),
    confirmBtn: t(isRetry.value ? 'releaseCenter.retryAction' : 'releaseCenter.executeAction'),
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      dialog.hide();
      const started = await act(
        'execute',
        () => releaseApi.executeRequest(...scope()),
        t(isRetry.value ? 'releaseCenter.executionRetried' : 'releaseCenter.executionStarted'),
        t('releaseCenter.executionStartFailed')
      );
      if (started) activeTab.value = 'execution';
    },
  });
}

function confirmRollback() {
  const dialog = DialogPlugin.confirm({
    header: t('releaseCenter.rollbackDialog'),
    body: [
      t('releaseCenter.rollbackConfirm', {
        title: request.value!.title,
        version: rollbackVersion.value,
      }),
      unknownConcepts.value &&
        t('workbench.rollbackNotFrozen', { version: rollbackVersion.value ?? '' }),
    ]
      .filter(Boolean)
      .join(' '),
    confirmBtn: { content: t('releaseCenter.rollbackConfirmBtn'), theme: 'danger' },
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      dialog.hide();
      if (await control('rollback')) activeTab.value = 'execution';
    },
  });
}

function control(action: 'pause' | 'resume' | 'rollback') {
  const call = {
    pause: releaseApi.pauseExecution,
    resume: releaseApi.resumeExecution,
    rollback: releaseApi.rollbackExecution,
  }[action];
  return act(
    action,
    () => call(...scope()),
    t(`releaseCenter.${action}ActionSuccess`),
    t(`releaseCenter.${action}ActionFailed`)
  );
}

// ── Settings tab ─────────────────────────────────────────────────────────────

const settings = computed(() => {
  const r = request.value;
  if (!r) return [];
  const { rollout_strategy: rollout, rollback_policy: rollback, ...snapshot } = r.request_snapshot;
  const errorRate = rollout?.pause_on_error_rate;
  return [
    ['requesterLabel', r.created_by_name || snapshot.requester_name || r.created_by],
    ['requesterEmail', r.created_by_email || snapshot.requester_email],
    ['createdAt', formatDateTime(r.created_at, locale.value)],
    ['policyField', snapshot.policy_name],
    ['minApprovals', snapshot.min_approvals],
    ['rolloutStrategy', labelRolloutStrategy(rollout || r.rollout_strategy)],
    ['batchIntervalField', rollout?.batch_interval_seconds],
    ['pauseOnErrorRate', errorRate ? `${Math.round(errorRate * 100)}%` : null],
    ['autoRollback', t(rollback?.auto_rollback ? 'common.enabled' : 'common.disabled')],
    ['maxFailedInstancesField', rollback?.max_failed_instances],
    ['metricGuard', rollback?.metric_guard],
    ['executionAttempts', `${r.execution_attempts} / ${r.max_execution_attempts}`],
  ].filter(([, value]) => value !== null && value !== undefined && value !== '');
});
</script>

<template>
  <div class="review">
    <header class="review__head">
      <div class="review__title">
        <RouterLink :to="{ name: 'project-release-requests', params: { orgId, projectId } }">
          {{ t('releaseCenter.navRequests') }}
        </RouterLink>
        <h1>{{ request?.title || t('releaseCenter.requestDetailTitle') }}</h1>
        <t-tag v-if="status" :theme="requestTheme(status)" variant="light">
          {{ t(`releaseCenter.statusMap.${status}`) }}
        </t-tag>
      </div>
      <div class="review__actions">
        <t-button
          v-if="mayRollBack"
          variant="outline"
          theme="danger"
          :loading="busy === 'rollback'"
          :disabled="busy !== null"
          @click="confirmRollback"
        >
          {{ t('releaseCenter.rollbackAction') }}
        </t-button>
        <t-button
          v-if="mayPause"
          variant="outline"
          :loading="busy === 'pause'"
          :disabled="busy !== null"
          @click="control('pause')"
        >
          {{ t('releaseCenter.pauseAction') }}
        </t-button>
        <t-button
          v-if="mayResume"
          theme="primary"
          :loading="busy === 'resume'"
          :disabled="busy !== null"
          @click="control('resume')"
        >
          {{ t('releaseCenter.resumeAction') }}
        </t-button>
        <t-button
          v-if="mayExecute"
          theme="primary"
          :loading="busy === 'execute'"
          :disabled="busy !== null"
          @click="confirmExecute"
        >
          {{ t(isRetry ? 'releaseCenter.retryAction' : 'releaseCenter.executeAction') }}
        </t-button>
        <template v-if="mayReview">
          <t-button
            v-if="can('request.reject')"
            variant="outline"
            theme="danger"
            :disabled="busy !== null"
            @click="openReview('reject')"
          >
            {{ t('releaseCenter.rejectAction') }}
          </t-button>
          <t-button
            v-if="can('request.approve')"
            theme="primary"
            :disabled="busy !== null"
            @click="openReview('approve')"
          >
            {{ t('releaseCenter.approveAction') }}
          </t-button>
        </template>
      </div>
    </header>

    <t-skeleton
      v-if="loading"
      class="review__loading"
      theme="paragraph"
      animation="gradient"
      :row-col="[{ width: '40%' }, { width: '100%' }, { width: '80%' }]"
    />
    <LoadFailed v-else-if="loadError" :message="loadError" @retry="load" />

    <template v-else-if="request">
      <p class="review__meta">
        <b>{{ request.ruleset_name }}</b>
        <span>
          <code>{{ fromVersion ?? t('workbench.firstRelease') }}</code> →
          <code>{{ request.version }}</code>
        </span>
        <span>{{ request.environment_name }}</span>
        <span>{{ t('workbench.instances', request.affected_instance_count) }}</span>
        <span>{{
          labelRolloutStrategy(
            request.request_snapshot.rollout_strategy || request.rollout_strategy
          )
        }}</span>
        <span v-if="canGoBack">{{ t('workbench.rollbackTo', { version: rollbackVersion }) }}</span>
      </p>
      <p v-if="isRetry && !attemptsLeft" class="review__note" role="status">
        {{ t('releaseCenter.retryLimitReachedHint', { count: request.max_execution_attempts }) }}
      </p>

      <div class="review__grid">
        <t-tabs v-model="activeTab" class="review__main">
          <t-tab-panel value="diff" :label="t('releaseCenter.tabDiff')">
            <blockquote class="review__summary">
              <p>{{ request.change_summary }}</p>
              <p v-if="request.release_note">{{ request.release_note }}</p>
              <footer>
                {{ request.created_by_name || request.created_by }} ·
                {{ formatDateTime(request.created_at, locale) }}
              </footer>
            </blockquote>
            <p v-for="note in notes" :key="String(note)" class="review__note" role="status">
              {{ note }}
            </p>
            <p v-if="baseline?.submittedAgainst" class="review__note" role="status">
              {{
                t('workbench.liveChanged', {
                  old: baseline.submittedAgainst,
                  current: fromVersion,
                })
              }}
            </p>
            <RulesetDiffView v-if="diff" :diff="diff" :concepts="concepts" />
            <template v-else>
              <p class="review__note" role="status">
                {{ t('workbench.noBaseline', { version: fromVersion ?? '' }) }}
              </p>
              <ul class="review__steps">
                <li v-for="step in stepNames" :key="step.kind + step.name">
                  {{ step.name }} <span>{{ t(`workbench.kind.${step.kind}`) }}</span>
                  <code v-if="step.detail">{{ step.detail }}</code>
                </li>
              </ul>
            </template>
          </t-tab-panel>

          <t-tab-panel
            value="execution"
            :label="t('releaseCenter.tabExecution')"
            :disabled="!execution"
          >
            <ReleaseProgress
              v-if="execution"
              :execution="execution"
              :rolled-back-to="request.status === 'rolled_back' ? rollbackVersion : null"
            />
          </t-tab-panel>

          <t-tab-panel value="config" :label="t('workbench.config')">
            <dl class="review__settings">
              <div v-for="[key, value] in settings" :key="String(key)">
                <dt>{{ t(`releaseCenter.${key}`) }}</dt>
                <dd>{{ value }}</dd>
              </div>
            </dl>
            <section
              v-if="request.request_snapshot.sub_rule_dependencies?.length"
              class="review__subrules"
            >
              <h2>{{ t('releaseCenter.subRuleDependencies') }}</h2>
              <ul>
                <li
                  v-for="item in request.request_snapshot.sub_rule_dependencies"
                  :key="item.asset_id"
                >
                  <b>{{ item.display_name || item.name }}</b>
                  <span>{{
                    t(item.scope === 'project' ? 'subRules.scopeProject' : 'subRules.scopeOrg')
                  }}</span>
                  <span>{{ t('releaseCenter.subRuleDraftSeq') }} #{{ item.draft_seq }}</span>
                  <span
                    >{{ t('releaseCenter.subRuleSnapshotHash') }}
                    <code :title="item.content_hash">{{ item.content_hash.slice(0, 12) }}</code>
                  </span>
                </li>
              </ul>
            </section>
          </t-tab-panel>

          <t-tab-panel value="history" :label="t('releaseCenter.tabHistory')">
            <ReleaseTimeline :entries="history" />
          </t-tab-panel>
        </t-tabs>

        <aside class="review__rail">
          <h2>
            {{
              t('workbench.approved', {
                n: request.approvals.filter((a) => a.decision === 'approved').length,
                total: request.request_snapshot.min_approvals ?? request.approvals.length,
              })
            }}
            <small>{{ request.request_snapshot.policy_name }}</small>
          </h2>
          <ul>
            <li v-for="item in request.approvals" :key="item.id">
              <div>
                <b>{{ item.reviewer_name }}</b>
                <span v-if="item.reviewer_id === auth.user?.id">{{ t('releaseCenter.you') }}</span>
                <t-tag
                  size="small"
                  variant="light"
                  :theme="
                    item.decision === 'approved'
                      ? 'success'
                      : item.decision === 'rejected'
                        ? 'danger'
                        : 'default'
                  "
                >
                  {{ t(`releaseCenter.approvalMap.${item.decision}`) }}
                </t-tag>
              </div>
              <p v-if="item.reviewer_email">{{ item.reviewer_email }}</p>
              <p v-if="item.decided_at">{{ formatDateTime(item.decided_at, locale) }}</p>
              <p v-if="item.comment" class="review__comment">{{ item.comment }}</p>
            </li>
          </ul>
        </aside>
      </div>
    </template>

    <t-dialog
      v-model:visible="review.visible"
      :header="
        t(review.mode === 'approve' ? 'releaseCenter.approveAction' : 'releaseCenter.rejectAction')
      "
      width="480px"
      :confirm-btn="{
        content: t(
          review.mode === 'approve' ? 'releaseCenter.approveAction' : 'releaseCenter.rejectAction'
        ),
        theme: review.mode === 'approve' ? 'primary' : 'danger',
        loading: busy === 'review',
      }"
      :cancel-btn="t('common.cancel')"
      @confirm="submitReview"
    >
      <p v-if="request" class="review__subject">
        <b>{{ request.ruleset_name }}</b>
        <code>{{ fromVersion ?? t('workbench.firstRelease') }}</code> →
        <code>{{ request.version }}</code> · {{ request.environment_name }}
      </p>
      <label class="review__field">
        <span>{{ t('releaseCenter.reviewComment') }}</span>
        <t-textarea v-model="review.comment" :autosize="{ minRows: 3, maxRows: 8 }" />
      </label>
    </t-dialog>
  </div>
</template>

<style scoped>
.review {
  height: 100%;
  padding: 16px 20px 24px;
  overflow-y: auto;
  font-size: 13px;
}

.review p,
.review ul {
  margin: 0;
  padding: 0;
  list-style: none;
}

.review code {
  font: 13px var(--ordo-font-mono);
}

.review__head {
  min-height: 32px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px 12px;
}

.review__title {
  min-width: 0;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 10px;
}

.review__title a {
  color: var(--ordo-text-secondary);
  text-decoration: none;
}

.review__title a::after {
  content: ' /';
}

.review__title a:hover {
  color: var(--ordo-accent);
}

.review__title h1 {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
  overflow-wrap: anywhere;
}

.review__actions {
  display: flex;
  gap: 8px;
}

.review__loading {
  margin-top: 20px;
}

.review .review__meta {
  margin: 8px 0 14px;
  display: flex;
  flex-wrap: wrap;
  gap: 4px 18px;
  color: var(--ordo-text-secondary);
}

.review__meta b,
.review__meta code {
  color: var(--ordo-text-primary);
}

.review__meta b {
  font-family: var(--ordo-font-mono);
}

.review .review__note {
  padding: 8px 16px;
  background: var(--ordo-warning-bg);
  color: var(--ordo-warning);
}

.review__meta + .review__note {
  margin-bottom: 14px;
  border-radius: var(--ordo-radius-md);
}

.review__grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 300px;
  align-items: start;
  gap: 16px;
}

.review__main,
.review__rail {
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  overflow: hidden;
}

.review__summary {
  margin: 0;
  padding: 14px 16px;
  border-bottom: 1px solid var(--ordo-border-light);
  font-size: 14px;
}

.review__summary p {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.review__summary footer {
  margin-top: 4px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.review .review__steps {
  padding: 12px 16px;
  line-height: 1.9;
}

.review__note + .review__note {
  padding-top: 0;
}

.review__steps span,
.review__steps code {
  margin-left: 8px;
  color: var(--ordo-text-secondary);
}

.review__settings {
  margin: 0;
  padding: 6px 16px;
}

.review__settings > div {
  padding: 8px 0;
  display: grid;
  grid-template-columns: 180px minmax(0, 1fr);
  gap: 12px;
}

.review__settings dt {
  color: var(--ordo-text-secondary);
}

.review__settings dd {
  margin: 0;
  overflow-wrap: anywhere;
}

.review__subrules {
  padding: 12px 16px;
  border-top: 1px solid var(--ordo-border-light);
}

.review h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}

.review__subrules li {
  margin-top: 8px;
  display: flex;
  flex-wrap: wrap;
  gap: 2px 16px;
  color: var(--ordo-text-secondary);
}

.review__subrules b {
  color: var(--ordo-text-primary);
}

.review__rail h2 {
  padding: 12px 16px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.review__rail small {
  display: block;
  font-size: 12px;
  font-weight: 400;
  color: var(--ordo-text-secondary);
}

.review__rail li {
  padding: 10px 16px;
}

.review__rail li + li {
  border-top: 1px solid var(--ordo-border-light);
}

.review__rail li > div {
  display: flex;
  align-items: center;
  gap: 8px;
}

.review__rail li span {
  color: var(--ordo-text-secondary);
}

.review__rail .t-tag {
  margin-left: auto;
}

.review__rail li p {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  overflow-wrap: anywhere;
}

.review__rail li .review__comment {
  margin-top: 4px;
  font-size: 13px;
  color: var(--ordo-text-primary);
  white-space: pre-wrap;
}

.review .review__subject {
  margin-bottom: 14px;
  overflow-wrap: anywhere;
}

.review__subject b {
  margin-right: 10px;
  font-family: var(--ordo-font-mono);
}

.review__field > span {
  display: block;
  margin-bottom: 6px;
  color: var(--ordo-text-secondary);
}

@media (max-width: 1080px) {
  .review {
    padding: 12px;
  }

  .review__grid {
    grid-template-columns: minmax(0, 1fr);
  }
}

@media (max-width: 720px) {
  .review__settings > div {
    grid-template-columns: minmax(0, 1fr);
    gap: 2px;
  }

  .review__actions {
    width: 100%;
  }

  .review__actions > * {
    flex: 1;
  }
}
</style>
