<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { useRoute, useRouter } from 'vue-router';
import { DialogPlugin, MessagePlugin } from 'tdesign-vue-next';
import { rulesetDraftApi, rulesetHistoryApi, unlessForbidden } from '@/api/platform-client';
import type { RulesetDeployment } from '@/api/types';
import LoadFailed from '@/components/release/LoadFailed.vue';
import RulesetDiffView from '@/components/release/RulesetDiffView.vue';
import { useAuthStore } from '@/stores/auth';
import { useOrgStore } from '@/stores/org';
import { useProjectStore } from '@/stores/project';
import { formatDateTime } from '@/utils/date';
import { historyActionText } from '@/utils/history-action';
import { DEPLOYMENT_LIMIT, liveDeployments } from '@/utils/release-baseline';
import { normalizeRuleset } from '@/utils/ruleset';
import { diffConcepts, diffRulesets } from '@/utils/ruleset-diff';
import {
  buildCheckpointVersionEntries,
  stripVersionSuffix,
  type CheckpointVersionEntry,
} from '@/utils/ruleset-version';

/** `seq` counts from the oldest version kept, as history entries name them. */
type Version = CheckpointVersionEntry & { seq: number };

const projectStore = useProjectStore();
const orgStore = useOrgStore();
const auth = useAuthStore();
const { t, locale } = useI18n();
const route = useRoute();
const router = useRouter();

const rulesNav = ref<HTMLElement | null>(null);
const canAdmin = computed(() => (auth.user ? orgStore.canAdmin(auth.user.id) : false));

const selected = ref<string | null>(null);
const versions = ref<Version[]>([]);
const deployments = ref<RulesetDeployment[]>([]);
const loading = ref(false);
const loadError = ref<string | null>(null);
const restoring = ref(false);
const from = ref<string | null>(null);
const to = ref<string | null>(null);

const byId = (id: string | null) => versions.value.find((v) => v.entry.id === id) ?? null;
const older = computed(() => byId(from.value));
const newer = computed(() => byId(to.value));

/** Which environments run a version now, on the entry that released it last. */
const liveIn = computed(() => {
  const result = new Map<string, string[]>();
  for (const item of liveDeployments(deployments.value)) {
    const entry =
      byId(item.id)?.entry ??
      (item.concepts == null
        ? versions.value.find(
            (v) => v.entry.source === 'publish' && v.version === stripVersionSuffix(item.version)
          )?.entry
        : undefined);
    if (!entry) continue;
    const name = item.environment_name ?? '';
    result.set(entry.id, [...(result.get(entry.id) ?? []), name].filter(Boolean));
  }
  return result;
});

const diff = computed(() => {
  const name = selected.value;
  if (!name || !older.value || !newer.value) return null;
  return diffRulesets(
    normalizeRuleset(older.value.entry.snapshot, name),
    normalizeRuleset(newer.value.entry.snapshot, name)
  );
});

// The same version can mean different things in two environments.
const releasedConcepts = ({ entry }: Version) =>
  entry.source === 'publish' ? deployments.value.find((d) => d.id === entry.id)?.concepts : null;
const legacy = (v: Version) =>
  v.entry.source === 'publish' &&
  deployments.value.length < DEPLOYMENT_LIMIT &&
  deployments.value.some(
    (d) => d.concepts === null && stripVersionSuffix(d.version) === v.version
  ) &&
  !releasedConcepts(v);
const concepts = computed(() => {
  const before = older.value && releasedConcepts(older.value);
  const after = newer.value && releasedConcepts(newer.value);
  return before && after ? diffConcepts(before, after) : undefined;
});

function what({ entry }: Version) {
  return entry.source === 'publish'
    ? historyActionText(t, entry.action)
    : t(`workbench.source.${entry.source}`);
}

// Rollbacks are recorded under the worker's own name, not a person's.
function who({ entry }: Version) {
  const name = entry.author_display_name;
  return !name || name === 'release_worker' ? t('releaseCenter.systemActor') : name;
}

async function load(name: string) {
  const project = projectStore.currentProject;
  const org = orgStore.currentOrg;
  if (!auth.token || !project || !org) return;
  loading.value = true;
  loadError.value = null;
  versions.value = [];
  try {
    const [history, deployed] = await Promise.all([
      rulesetHistoryApi.list(auth.token, project.id, name),
      unlessForbidden(
        rulesetDraftApi.listDeployments(auth.token, org.id, project.id, name, DEPLOYMENT_LIMIT)
      ),
    ]);
    // Another ruleset was picked in the meantime.
    if (selected.value !== name) return;
    const entries = buildCheckpointVersionEntries(history.entries);
    versions.value = entries.map((item, index) => ({ ...item, seq: entries.length - index }));
    deployments.value = deployed ?? [];

    const query = route.query.rule === name ? route.query : {};
    const known = (id: unknown) => (typeof id === 'string' && byId(id) ? id : null);
    // Start with the question people come with: what differs from what is live?
    to.value = known(query.to) ?? versions.value[0]?.entry.id ?? null;
    const live = versions.value.find((v) => liveIn.value.has(v.entry.id))?.entry.id;
    from.value =
      known(query.from) ?? (live && live !== to.value ? live : versions.value[1]?.entry.id) ?? null;
  } catch (e: any) {
    if (selected.value === name) loadError.value = e.message || t('versions.loadFailed');
  } finally {
    if (selected.value === name) loading.value = false;
  }
}

// The rule named in the address, else the one open in the editor, else the first.
watch(
  () => projectStore.rulesets,
  (list) => {
    if (list.some((item) => item.name === selected.value)) return;
    const find = (name: unknown) => list.find((item) => item.name === name);
    selected.value =
      (find(route.query.rule) ?? find(projectStore.activeTabName) ?? list[0])?.name ?? null;
  },
  { immediate: true }
);
watch(
  selected,
  (name) => {
    from.value = to.value = null;
    if (name) void load(name);
    else versions.value = [];
  },
  { immediate: true }
);

// On a narrow screen the rules are one scrolling row.
watch([selected, rulesNav], async () => {
  await nextTick();
  rulesNav.value
    ?.querySelector('[aria-current="true"]')
    ?.scrollIntoView({ block: 'nearest', inline: 'center' });
});

// A reload or a shared link shows the same comparison.
watch([from, to], () => {
  if (!selected.value || !from.value || !to.value || route.name !== 'versions') return;
  void router.replace({ query: { rule: selected.value, from: from.value, to: to.value } });
});

function confirmRestore(target: Version) {
  const name = selected.value!;
  const dialog = DialogPlugin.confirm({
    header: t('workbench.restoreTitle'),
    body: t('workbench.restoreBody', { name, version: target.display_version }),
    confirmBtn: t('workbench.restoreTitle'),
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      dialog.hide();
      await restore(name, target);
    },
  });
}

async function restore(name: string, target: Version) {
  const project = projectStore.currentProject;
  if (!auth.token || !project) return;
  restoring.value = true;
  try {
    // Only a restore that was saved gets a history entry.
    const restored = await projectStore.restoreDraft(name, target.entry.snapshot);
    if (restored.conflict) throw new Error(t('versions.rollbackFailed'));
    await rulesetHistoryApi
      .append(auth.token, project.id, name, [
        {
          id: crypto.randomUUID(),
          action: `restore version #${target.seq}`,
          source: 'restore',
          snapshot: restored.ruleset,
        },
      ])
      // The draft is restored either way.
      .catch((error) => console.error('[history] failed to record a restore:', error));
    MessagePlugin.success(
      t('versions.rollbackSuccess', { seq: target.seq, version: restored.ruleset.config.version })
    );
    await projectStore.fetchRulesets();
    // The address still names the versions compared before.
    await router.replace({ query: {} });
    if (selected.value === name) await load(name);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('versions.rollbackFailed'));
  } finally {
    restoring.value = false;
  }
}
</script>

<template>
  <div class="versions">
    <nav ref="rulesNav" class="versions__rules" :aria-label="t('versions.rulesets')">
      <button
        v-for="item in projectStore.rulesets"
        :key="item.name"
        type="button"
        class="versions__rule"
        :aria-current="item.name === selected"
        @click="selected = item.name"
      >
        <span>{{ item.name }}</span>
        <code>{{ item.version }}</code>
      </button>
      <p v-if="!projectStore.rulesets.length">
        {{ projectStore.rulesetsError ?? t('versions.noRulesets') }}
      </p>
    </nav>

    <section class="versions__list" :aria-label="t('versions.title')">
      <div v-if="loading" class="versions__loading"><t-loading size="small" /></div>
      <LoadFailed v-else-if="loadError" :message="loadError" @retry="load(selected!)" />
      <p v-else-if="!versions.length">{{ selected ? t('versions.noVersions') : '' }}</p>
      <template v-else>
        <div class="versions__legend" aria-hidden="true">
          <span>{{ t('workbench.compareFrom') }}</span>
          <span>{{ t('workbench.compareTo') }}</span>
        </div>
        <article
          v-for="v in versions"
          :key="v.entry.id"
          :class="{ 'is-picked': v.entry.id === from || v.entry.id === to }"
        >
          <input
            v-model="from"
            type="radio"
            name="from"
            :value="v.entry.id"
            :aria-label="`${t('workbench.compareFrom')} ${v.display_version}`"
          />
          <input
            v-model="to"
            type="radio"
            name="to"
            :value="v.entry.id"
            :aria-label="`${t('workbench.compareTo')} ${v.display_version}`"
          />
          <div>
            <b>{{ v.display_version }}</b>
            <em v-if="liveIn.has(v.entry.id)">
              {{ [t('workbench.live'), ...liveIn.get(v.entry.id)!].join(' · ') }}
            </em>
            <p>{{ what(v) }}</p>
            <p v-if="legacy(v)">{{ t('deployments.notFrozen') }}</p>
            <p>{{ who(v) }} · {{ formatDateTime(v.entry.created_at, locale) }}</p>
          </div>
        </article>
      </template>
    </section>

    <section class="versions__diff">
      <template v-if="diff && older && newer">
        <header>
          <h1>
            <code>{{ older.display_version }}</code> → <code>{{ newer.display_version }}</code>
          </h1>
          <t-button
            v-if="canAdmin"
            variant="outline"
            :loading="restoring"
            @click="confirmRestore(older)"
          >
            {{ t('workbench.restoreDraft', { version: older.display_version }) }}
          </t-button>
        </header>
        <RulesetDiffView :diff="diff" :concepts="concepts" />
      </template>
      <p v-else-if="versions.length">{{ t('workbench.pickTwo') }}</p>
    </section>
  </div>
</template>

<style scoped>
.versions {
  height: 100%;
  display: grid;
  grid-template-columns: 208px 300px minmax(0, 1fr);
  font-size: 13px;
  background: var(--ordo-bg-app);
}

.versions > * {
  min-height: 0;
  overflow: auto;
}

.versions p {
  margin: 0;
}

.versions code {
  font-family: var(--ordo-font-mono);
}

.versions__rules,
.versions__list {
  border-right: 1px solid var(--ordo-border-color);
}

.versions__list {
  background: var(--ordo-bg-panel);
}

.versions__rules {
  padding: 6px 0;
}

.versions__rule {
  width: 100%;
  min-height: 28px;
  padding: 4px 12px;
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  border: 0;
  background: none;
  color: var(--ordo-text-primary);
  font: 12px var(--ordo-font-mono);
  text-align: left;
  cursor: pointer;
}

.versions__rule span {
  overflow: hidden;
  text-overflow: ellipsis;
}

.versions__rule code {
  color: var(--ordo-text-secondary);
}

.versions__rule:hover {
  background: var(--ordo-hover-bg);
}

.versions__rule:focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.versions__rule[aria-current='true'] {
  background: var(--ordo-bg-pressed);
  font-weight: 600;
  box-shadow: inset 2px 0 0 var(--ordo-accent);
}

.versions__legend {
  position: sticky;
  top: 0;
  z-index: 1;
  padding: 7px 12px;
  display: grid;
  grid-template-columns: 24px 24px;
  gap: 6px;
  background: var(--ordo-bg-toolbar);
  border-bottom: 1px solid var(--ordo-border-light);
  font-size: 12px;
  text-align: center;
  white-space: nowrap;
  color: var(--ordo-text-secondary);
}

.versions__list article {
  padding: 8px 12px;
  display: grid;
  grid-template-columns: 24px 24px minmax(0, 1fr);
  column-gap: 6px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.versions__list article.is-picked {
  background: var(--ordo-bg-row-open);
}

.versions__list input {
  width: 16px;
  height: 16px;
  margin: 1px auto 0;
  accent-color: var(--ordo-accent);
  cursor: pointer;
}

.versions__list b {
  font: 600 13px var(--ordo-font-mono);
}

.versions__list em {
  margin-left: 8px;
  font-style: normal;
  font-size: 12px;
  font-weight: 600;
  color: var(--ordo-success);
}

.versions__list article p {
  font-size: 12px;
  color: var(--ordo-text-secondary);
  overflow-wrap: anywhere;
}

.versions > * > p,
.versions__loading {
  padding: 32px 16px;
  text-align: center;
  color: var(--ordo-text-secondary);
}

.versions__diff header {
  position: sticky;
  top: 0;
  z-index: 1;
  min-height: 44px;
  padding: 6px 16px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 6px 12px;
  background: var(--ordo-bg-panel);
  border-bottom: 1px solid var(--ordo-border-color);
}

.versions__diff h1 {
  margin: 0;
  font-size: 14px;
  font-weight: 500;
}

.versions__diff h1 code {
  font-weight: 600;
}

.versions__diff .diff {
  background: var(--ordo-bg-panel);
  border-bottom: 1px solid var(--ordo-border-color);
}

@media (max-width: 1080px) {
  .versions {
    display: block;
    overflow: auto;
  }

  .versions__rules {
    display: flex;
    padding: 0;
    border-bottom: 1px solid var(--ordo-border-color);
    border-right: 0;
  }

  .versions__rule {
    width: auto;
    min-height: 40px;
    flex-shrink: 0;
  }

  .versions__rule[aria-current='true'] {
    box-shadow: inset 0 -2px 0 var(--ordo-accent);
  }

  .versions__list {
    max-height: 264px;
    border-bottom: 1px solid var(--ordo-border-color);
    border-right: 0;
  }

  .versions__diff {
    overflow: visible;
  }
}
</style>
