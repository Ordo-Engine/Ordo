<script setup lang="ts">
import { ref, computed, nextTick, onMounted, onUnmounted, toRaw, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { isSupportedHitPolicy } from '@ordo-engine/editor-core';
import { useAuthStore } from '@/stores/auth';
import { useOrgStore } from '@/stores/org';
import { useProjectStore } from '@/stores/project';
import { useCatalogStore } from '@/stores/catalog';
import { useEnvironmentStore } from '@/stores/environment';
import { useRbacStore } from '@/stores/rbac';
import { useTestStore } from '@/stores/test';
import ChangeHistoryPanel from '@/components/ChangeHistoryPanel.vue';
import TestCasePanel from './TestCasePanel.vue';
import RuleOutline from './RuleOutline.vue';
import RunDock from './RunDock.vue';
import AiSidebar from '@/components/project/AiSidebar.vue';
import { rulesetHistoryApi, subRuleApi } from '@/api/platform-client';
import DraftConflictDialog from '@/components/project/DraftConflictDialog.vue';
import { materializeConceptsForExecution } from '@/utils/concepts';
import { normalizeRuleset, stripRuntimeGeneratedArtifacts } from '@/utils/ruleset';
import { redoIndex, rulesetContentKey, savedDraftIndex, undoIndex } from '@/utils/ruleset-history';
import { stripVersionSuffix } from '@/utils/ruleset-version';
import type {
  AppendRulesetHistoryEntry,
  DraftConflictResponse,
  FactDataType,
  RulesetHistoryEntry,
  RulesetHistorySource,
  SubRuleAssetMeta,
} from '@/api/types';
import { MessagePlugin, DialogPlugin } from 'tdesign-vue-next';
import {
  OrdoFlowEditor,
  OrdoDecisionTable,
  createEmptyFlowDocument,
  createEmptyTableDocument,
  documentToRuleSet,
  decompileStepsToTable,
  compileTableToSteps,
  generateId,
  Step,
  type RuleSet,
  type ExecutionTraceData,
  type FieldSuggestion,
  type SubRuleBinding,
  type SubRuleGraph,
  type SubRuleOutput,
  type SubRuleStep,
  type TerminalStep,
  type SubRuleAssetOption,
  type ExtractSubRulePayload,
  type DecisionTable,
} from '@ordo-engine/editor-vue';

const route = useRoute();
const router = useRouter();
const auth = useAuthStore();
const orgStore = useOrgStore();
const projectStore = useProjectStore();
const catalogStore = useCatalogStore();
const environmentStore = useEnvironmentStore();
const rbacStore = useRbacStore();
const testStore = useTestStore();
const { t } = useI18n();

const LOCAL_HISTORY_LIMIT = 120;
const HISTORY_SYNC_DELAY_MS = 700;
const EDIT_HISTORY_COMMIT_DELAY_MS = 450;
const pendingSubRuleAssets = new Set<string>();

const orgId = computed(() => route.params.orgId as string);
const projectId = computed(() => route.params.projectId as string);
const rulesetNameParam = computed(() => route.params.rulesetName as string | undefined);

const projectBase = computed(() => `/orgs/${orgId.value}/projects/${projectId.value}`);

// ── Editor mode — stored per-tab so switching tabs restores correct mode ─────
const editorMode = ref<'form' | 'flow' | 'table'>('form');
const tabModes = new Map<string, 'form' | 'flow' | 'table'>();
// The rule list is a column on wide screens and a drawer on narrow ones.
const showRuleList = ref(!window.matchMedia('(max-width: 1080px)').matches);
const ruleFilter = ref('');
const showHistoryPanel = ref(false);
const showAiPanel = ref(false);
const showKnowledgeAdvisorPanel = ref(false);

function switchToTab(name: string) {
  if (projectStore.activeTabName) {
    flushPendingEditHistory(projectStore.activeTabName);
  }
  projectStore.activeTabName = name;
  editorMode.value = tabModes.get(name) ?? 'form';
}

// ── Local history (per-tab, PS-style) ────────────────────────────────────────
interface TabHistoryState {
  /** Oldest first. */
  entries: RulesetHistoryEntry[];
  /** Snapshots written by releases, to compare the draft with what is live. */
  releases: RulesetHistoryEntry[];
  currentIndex: number;
  loaded: boolean;
  loading: boolean;
  syncing: boolean;
}

const historyStates = ref<Record<string, TabHistoryState>>({});
const historyPanelCollapsed = ref(false);
const pendingHistoryEntries = new Map<string, AppendRulesetHistoryEntry[]>();
const historyFlushTimers = new Map<string, ReturnType<typeof setTimeout>>();
const savedRulesetSnapshots = new Map<string, string>();
const pendingEditHistory = new Map<string, { ruleset: RuleSet; action: string }>();
const editHistoryTimers = new Map<string, ReturnType<typeof setTimeout>>();

function cloneRuleset(ruleset: RuleSet): RuleSet {
  return JSON.parse(JSON.stringify(ruleset));
}

// Canvas layout is stored with the rule but is not a rule change. It gets its own
// status so that arranging a diagram neither marks the rule as modified nor
// disappears without a word on reload.
function serializeLayout(ruleset: RuleSet): string {
  const metadata = ruleset.config.metadata ?? {};
  return JSON.stringify([
    Object.keys(metadata)
      .filter((key) => key.startsWith('_flow'))
      .sort()
      .map((key) => [key, metadata[key]]),
    ruleset.steps.map((step) => [step.id, step.position?.x, step.position?.y]),
    (ruleset.groups ?? []).map((g) => [g.id, g.position?.x, g.position?.y, g.size]),
  ]);
}

const savedLayouts = ref<Record<string, string>>({});

function markSaved(name: string, ruleset: RuleSet) {
  savedRulesetSnapshots.set(name, rulesetContentKey(ruleset));
  savedLayouts.value[name] = serializeLayout(ruleset);
}

function getHistoryState(name: string): TabHistoryState {
  if (!historyStates.value[name]) {
    historyStates.value[name] = {
      entries: [],
      releases: [],
      currentIndex: -1,
      loaded: false,
      loading: false,
      syncing: false,
    };
  }
  return historyStates.value[name];
}

const activeHistoryState = computed(() => {
  const tab = projectStore.activeTab;
  if (!tab) return null;
  return getHistoryState(tab.name);
});

const activeHistoryEntries = computed(() => activeHistoryState.value?.entries ?? []);
const activeHistoryIndex = computed(() => activeHistoryState.value?.currentIndex ?? -1);
// Snapshots are never edited in place, so tracking every field of them is wasted.
const undoTarget = computed(() =>
  undoIndex(toRaw(activeHistoryEntries.value), activeHistoryIndex.value)
);
const redoTarget = computed(() =>
  redoIndex(toRaw(activeHistoryEntries.value), activeHistoryIndex.value)
);
const canUndoHistory = computed(() => undoTarget.value !== -1);
const canRedoHistory = computed(() => redoTarget.value !== -1);

function createHistoryEntry(
  rulesetName: string,
  ruleset: RuleSet,
  action: string,
  source: RulesetHistorySource
): RulesetHistoryEntry {
  return {
    id: `history_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`,
    ruleset_name: rulesetName,
    action,
    source,
    created_at: new Date().toISOString(),
    author_id: auth.user?.id ?? 'local',
    author_email: auth.user?.email ?? '',
    author_display_name: auth.user?.display_name ?? '',
    snapshot: cloneRuleset(ruleset),
  };
}

function syncDecisionTableFromRuleset(name: string, ruleset: RuleSet) {
  const metaTableStr = ruleset.config.metadata?._table;
  if (metaTableStr) {
    try {
      decisionTables.value[name] = JSON.parse(metaTableStr);
      return;
    } catch {
      // fall through to decompile
    }
  }

  const table = decompileStepsToTable(ruleset.steps, ruleset.startStepId);
  if (table) {
    decisionTables.value[name] = table;
  } else {
    delete decisionTables.value[name];
  }
}

function updateRulesetState(name: string, ruleset: RuleSet) {
  const snapshot = cloneRuleset(ruleset);
  const savedSnapshot = savedRulesetSnapshots.get(name);
  const dirty = savedSnapshot ? savedSnapshot !== rulesetContentKey(snapshot) : true;
  projectStore.setTabRuleset(name, snapshot, dirty);
  syncDecisionTableFromRuleset(name, snapshot);
}

function buildHistoryAction(previous: RuleSet, next: RuleSet) {
  if (next.steps.length > previous.steps.length) {
    return t('historyPanel.actionAddStep');
  }
  if (next.steps.length < previous.steps.length) {
    return t('historyPanel.actionRemoveStep');
  }
  if (previous.startStepId !== next.startStepId) {
    return t('historyPanel.actionSetStart');
  }
  if (
    previous.config.name !== next.config.name ||
    previous.config.version !== next.config.version ||
    previous.config.description !== next.config.description
  ) {
    return t('historyPanel.actionUpdateSettings');
  }
  if (editorMode.value === 'table') {
    return t('historyPanel.actionEditTable');
  }
  if (editorMode.value === 'flow') {
    return t('historyPanel.actionEditFlow');
  }
  return t('historyPanel.actionEditRuleset');
}

function queueHistoryPersistence(name: string, entry: RulesetHistoryEntry) {
  if (!canEdit.value) return;

  const queue = pendingHistoryEntries.get(name) ?? [];
  queue.push({
    id: entry.id,
    action: entry.action,
    source: entry.source,
    created_at: entry.created_at,
    snapshot: cloneRuleset(entry.snapshot),
  });
  pendingHistoryEntries.set(name, queue);

  const timer = historyFlushTimers.get(name);
  if (timer) clearTimeout(timer);

  const state = getHistoryState(name);
  state.syncing = true;

  historyFlushTimers.set(
    name,
    setTimeout(() => {
      void flushHistoryQueue(name);
    }, HISTORY_SYNC_DELAY_MS)
  );
}

function flushPendingEditHistory(name: string) {
  const timer = editHistoryTimers.get(name);
  if (timer) {
    clearTimeout(timer);
    editHistoryTimers.delete(name);
  }

  const pending = pendingEditHistory.get(name);
  if (!pending) return;

  pendingEditHistory.delete(name);
  pushHistoryEntry(name, pending.ruleset, pending.action, 'edit');
}

function scheduleEditHistoryEntry(name: string, ruleset: RuleSet, action: string) {
  pendingEditHistory.set(name, {
    ruleset: cloneRuleset(ruleset),
    action,
  });

  const timer = editHistoryTimers.get(name);
  if (timer) clearTimeout(timer);

  editHistoryTimers.set(
    name,
    setTimeout(() => {
      flushPendingEditHistory(name);
    }, EDIT_HISTORY_COMMIT_DELAY_MS)
  );
}

async function flushHistoryQueue(name: string) {
  const timer = historyFlushTimers.get(name);
  if (timer) {
    clearTimeout(timer);
    historyFlushTimers.delete(name);
  }

  const queue = pendingHistoryEntries.get(name);
  const state = getHistoryState(name);
  if (!queue?.length || !auth.token || !projectStore.currentProject) {
    state.syncing = false;
    return;
  }

  pendingHistoryEntries.delete(name);

  try {
    await rulesetHistoryApi.append(auth.token, projectStore.currentProject.id, name, queue);
    state.syncing = false;
  } catch (error) {
    const retryQueue = [...queue, ...(pendingHistoryEntries.get(name) ?? [])];
    pendingHistoryEntries.set(name, retryQueue);
    state.syncing = true;
  }
}

function pushHistoryEntry(
  name: string,
  ruleset: RuleSet,
  action: string,
  source: RulesetHistorySource,
  persist = true
) {
  const state = getHistoryState(name);
  const currentEntry = state.entries[state.currentIndex];

  if (
    source === 'edit' &&
    currentEntry?.snapshot &&
    rulesetContentKey(currentEntry.snapshot) === rulesetContentKey(ruleset)
  ) {
    return;
  }

  if (state.currentIndex < state.entries.length - 1) {
    state.entries = state.entries.slice(0, state.currentIndex + 1);
  }

  state.entries.push(createHistoryEntry(name, ruleset, action, source));
  if (state.entries.length > LOCAL_HISTORY_LIMIT) {
    state.entries = state.entries.slice(state.entries.length - LOCAL_HISTORY_LIMIT);
  }
  state.currentIndex = state.entries.length - 1;

  if (persist) {
    queueHistoryPersistence(name, state.entries[state.currentIndex]);
  }
}

function applyHistoryIndex(name: string, index: number) {
  const state = getHistoryState(name);
  const entry = state.entries[index];
  if (!entry) return;

  state.currentIndex = index;
  updateRulesetState(name, entry.snapshot);
}

function undoHistory() {
  const tab = projectStore.activeTab;
  if (!tab) return;
  // The last keystrokes may not be a step yet.
  flushPendingEditHistory(tab.name);
  if (canUndoHistory.value) applyHistoryIndex(tab.name, undoTarget.value);
}

function redoHistory() {
  const tab = projectStore.activeTab;
  if (!tab) return;
  flushPendingEditHistory(tab.name);
  if (canRedoHistory.value) applyHistoryIndex(tab.name, redoTarget.value);
}

function restoreHistory(index: number) {
  const tab = projectStore.activeTab;
  if (!tab) return;
  flushPendingEditHistory(tab.name);

  const state = getHistoryState(tab.name);
  const entry = state.entries[index];
  if (!entry) return;

  if (rulesetContentKey(tab.ruleset) === rulesetContentKey(entry.snapshot)) {
    state.currentIndex = index;
    return;
  }

  updateRulesetState(tab.name, entry.snapshot);
  pushHistoryEntry(
    tab.name,
    entry.snapshot,
    t('historyPanel.actionRestoreSnapshot', { action: entry.action }),
    'restore'
  );
}

function resetTabHistory(name: string) {
  const editTimer = editHistoryTimers.get(name);
  if (editTimer) {
    clearTimeout(editTimer);
    editHistoryTimers.delete(name);
  }
  pendingEditHistory.delete(name);

  const timer = historyFlushTimers.get(name);
  if (timer) {
    clearTimeout(timer);
    historyFlushTimers.delete(name);
  }
  pendingHistoryEntries.delete(name);
  savedRulesetSnapshots.delete(name);
  delete savedLayouts.value[name];
  delete historyStates.value[name];
}

async function disposeTabHistory(name: string) {
  await flushHistoryQueue(name);
  resetTabHistory(name);
}

async function ensureHistoryLoaded(name: string, ruleset: RuleSet) {
  const state = getHistoryState(name);
  if (state.loaded || state.loading) return;

  state.loading = true;
  const currentSnapshot = cloneRuleset(ruleset);
  const unsaved = projectStore.openTabs.find((item) => item.name === name)?.dirty;
  const loadedEntries: RulesetHistoryEntry[] = [];

  try {
    if (auth.token && projectStore.currentProject) {
      const response = await rulesetHistoryApi.list(
        auth.token,
        projectStore.currentProject.id,
        name
      );
      // The API lists the newest entry first.
      for (const entry of [...response.entries].reverse()) {
        loadedEntries.push({ ...entry, snapshot: normalizeRuleset(entry.snapshot, name) });
      }
    }
  } catch (error) {
    console.error('[history] failed to load ruleset history:', error);
  }

  // Undo starts from the saved draft: what came before it is one step back at a
  // time, and edits that were never saved are ahead of it, to redo.
  let currentIndex = savedDraftIndex(loadedEntries, currentSnapshot);
  if (currentIndex === -1) {
    loadedEntries.push(
      createHistoryEntry(name, currentSnapshot, t('historyPanel.actionOpenCurrent'), 'sync')
    );
    currentIndex = loadedEntries.length - 1;
  }

  // Edits made while the history was loading come after the draft.
  if (state.entries.length > 0) {
    state.entries = [...loadedEntries.slice(0, currentIndex + 1), ...state.entries];
    state.currentIndex = state.entries.length - 1;
  } else {
    state.entries = loadedEntries;
    state.currentIndex = currentIndex;
  }
  state.releases = loadedEntries.filter((entry) => entry.source === 'publish');
  state.loaded = true;
  state.loading = false;
  state.syncing = false;

  // A tab can come back with edits that were never saved. Those are not the
  // content to compare against: it stays unsaved until the next save.
  if (!unsaved) markSaved(name, currentSnapshot);
}

// ── Execution panel ──────────────────────────────────────────────────────────
const showExecution = ref(false);

// ── Test case panel ───────────────────────────────────────────────────────────
const showTests = ref(false);
const testsHeight = ref(280);

function toggleTests() {
  showTests.value = !showTests.value;
}

function toggleExecution() {
  showExecution.value = !showExecution.value;
  if (showExecution.value) void hydrateActiveExecutionSubRules();
}

// ── Execution trace overlay (for "show in flow") ─────────────────────────────
const executionTrace = ref<ExecutionTraceData | null>(null);
const flowTraceMode = ref(false);

function handleShowInFlow(trace: typeof executionTrace.value) {
  executionTrace.value = trace
    ? { ...trace, steps: [...trace.steps], path: [...trace.path] }
    : null;
  flowTraceMode.value = true;
  setEditorMode('flow');
}

async function handleOpenSubRuleTrace(payload: {
  refName: string;
  focusStepId?: string;
  trace: NonNullable<typeof executionTrace.value>;
}) {
  await handleOpenSubRule(payload.refName);
  executionTrace.value = {
    ...payload.trace,
    steps: [...payload.trace.steps],
    path: [...payload.trace.path],
  };
  flowTraceMode.value = true;
  setEditorMode('flow');
}

function clearFlowTrace() {
  executionTrace.value = null;
  flowTraceMode.value = false;
}

// Live result of the run panel: highlights the path without locking the canvas.
function handleRunTrace(trace: ExecutionTraceData | null) {
  executionTrace.value = trace;
  flowTraceMode.value = false;
}

// A path belongs to the rule it ran on.
watch(() => projectStore.activeTabName, clearFlowTrace);

function handleShowAsFlow() {
  setEditorMode('flow');
}

// ── Create dialog ─────────────────────────────────────────────────────────────
const showCreate = ref(false);
const creating = ref(false);
const newName = ref('');
const newType = ref<'flow' | 'table'>('flow');
const showCreateSubRule = ref(false);
const creatingSubRuleAsset = ref(false);
const newSubRuleName = ref('');
const newSubRuleDisplayName = ref('');
const newSubRuleDescription = ref('');
const saving = ref(false);
const subRuleAssets = ref<SubRuleAssetMeta[]>([]);
const subRuleAssetsLoading = ref(false);
const subRuleAssetsLoaded = ref(false);
const subRuleDraftCache = ref<Record<string, RuleSet>>({});
const subRuleHydrationLoading = ref(false);
const subRuleHydrationError = ref<string | null>(null);
const subRuleHydrationSeq = ref(0);
const subRuleParentTabs = new Map<string, string>();
const extractingSubRule = ref(false);
const creatingKnowledgeFacts = ref(false);
const extractSubRuleState = ref<{
  parentTabName: string;
  payload: ExtractSubRulePayload;
  name: string;
  displayName: string;
  description: string;
} | null>(null);
const conflictState = ref<{
  rulesetName: string;
  localDraft: RuleSet;
  serverDraft: RuleSet;
  serverSeq: number;
} | null>(null);

// ── Permissions ───────────────────────────────────────────────────────────────
const canEdit = computed(() => {
  if (!auth.user) return false;
  return rbacStore.can('ruleset:edit') || orgStore.canEdit(auth.user.id);
});

const canAdmin = computed(() => {
  if (!auth.user) return false;
  return rbacStore.can('project:manage') || orgStore.canAdmin(auth.user.id);
});

const canPublish = computed(() => {
  if (!auth.user) return false;
  return rbacStore.can('ruleset:publish') || orgStore.canAdmin(auth.user.id);
});

const activeRulesetMeta = computed(() => {
  const tab = projectStore.activeTab;
  if (!tab) return null;
  return projectStore.draftMetas.find((item) => item.name === tab.name) ?? null;
});

const activeDraftVersion = computed(() =>
  stripVersionSuffix(projectStore.activeTab?.ruleset.config.version)
);

const activePublishedVersion = computed(() =>
  stripVersionSuffix(activeRulesetMeta.value?.published_version)
);

const publishedRuleset = computed<RuleSet | null>(() => {
  const version = activePublishedVersion.value;
  if (!version) return null;
  const entry = [...(activeHistoryState.value?.releases ?? [])]
    .reverse()
    .find((item) => stripVersionSuffix(item.snapshot.config.version) === version);
  if (!entry) return null;
  try {
    return materializeConceptsForExecution(
      buildExecutableRuleset(normalizeRuleset(entry.snapshot, entry.ruleset_name)),
      catalogStore.concepts
    );
  } catch {
    return null;
  }
});

const saveState = computed<'dirty' | 'layout' | 'saved'>(() => {
  const tab = projectStore.activeTab;
  if (!tab || saving.value) return 'saved';
  if (tab.dirty) return 'dirty';
  const layout = savedLayouts.value[tab.name];
  return layout && layout !== serializeLayout(tab.ruleset) ? 'layout' : 'saved';
});

const requiresVersionBump = computed(
  () => !!activePublishedVersion.value && activePublishedVersion.value === activeDraftVersion.value
);

const subRuleAssetOptions = computed<SubRuleAssetOption[]>(() =>
  subRuleAssets.value.map((asset) => ({
    name: asset.name,
    scope: asset.scope,
    displayName: asset.display_name,
    description: asset.description,
  }))
);

const projectSubRuleAssets = computed(() =>
  subRuleAssets.value
    .filter((asset) => asset.scope === 'project')
    .slice()
    .sort((left, right) => left.name.localeCompare(right.name))
);

const catalogFieldSuggestions = computed<FieldSuggestion[]>(() => [
  ...catalogStore.facts.map((fact) => ({
    path: fact.name,
    value: `$.${fact.name}`,
    insertText: `$.${fact.name}`,
    label: fact.name,
    type: fact.data_type,
    description: fact.description,
    source: 'fact' as const,
  })),
  ...catalogStore.concepts.map((concept) => ({
    path: concept.name,
    value: concept.name,
    insertText: concept.name,
    label: concept.name,
    type: concept.data_type,
    description: concept.description || concept.expression,
    source: 'concept' as const,
  })),
]);

const activeSubRuleName = computed(() => {
  const tab = projectStore.activeTab;
  if (tab?.kind !== 'sub_rule') return null;
  return tab.name.startsWith('§') ? tab.name.slice(1) : tab.name;
});

const activeSubRuleParentName = computed(() => {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind !== 'sub_rule') return null;
  return subRuleParentTabs.get(tab.name) ?? null;
});

type RulesetStep = RuleSet['steps'][number];

interface RulesetGraphEdge {
  source: string;
  target: string;
}

interface SubRuleSuggestion {
  id: string;
  kind: 'group' | 'decision' | 'chain';
  title: string;
  description: string;
  stepIds: string[];
  entryStepId: string;
  entryName: string;
  stepCount: number;
  score: number;
}

interface SubRuleCandidateValidation {
  entryId: string;
  exitTargetId?: string;
}

interface SubRuleExecutionRef {
  refName: string;
  assetName: string;
  scope: 'project' | 'org';
}

interface KnowledgeFieldRef {
  name: string;
  dataType: FactDataType;
  count: number;
}

interface RulesetKnowledgeAnalysis {
  referencedFields: KnowledgeFieldRef[];
  missingFields: KnowledgeFieldRef[];
  knownInputCount: number;
  contractInputCount: number;
  contractOutputCount: number;
  hasContract: boolean;
}

const activeSubRuleSuggestions = computed<SubRuleSuggestion[]>(() => {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind === 'sub_rule' || activeSubRuleName.value || tab.ruleset.steps.length < 3)
    return [];
  return analyzeSubRuleSuggestions(tab.ruleset).slice(0, 3);
});

const pendingSubRuleSuggestionId = ref<string | null>(null);

const activeDecisionContract = computed(() => {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind === 'sub_rule') return null;
  return catalogStore.contracts.find((contract) => contract.ruleset_name === tab.name) ?? null;
});

const activeKnowledgeAnalysis = computed<RulesetKnowledgeAnalysis | null>(() => {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind === 'sub_rule') return null;

  const knownNames = new Set([
    ...catalogStore.facts.map((fact) => fact.name),
    ...catalogStore.concepts.map((concept) => concept.name),
  ]);
  const referencedFields = collectRulesetInputRefs(tab.ruleset);
  const missingFields = referencedFields.filter((field) => !knownNames.has(field.name));
  const contract = activeDecisionContract.value;

  return {
    referencedFields,
    missingFields,
    knownInputCount: referencedFields.length - missingFields.length,
    contractInputCount: contract?.input_fields.length ?? 0,
    contractOutputCount: contract?.output_fields.length ?? 0,
    hasContract: Boolean(contract),
  };
});

const knowledgeAdvisorVisible = computed(() => {
  const analysis = activeKnowledgeAnalysis.value;
  return Boolean(projectStore.activeTab && projectStore.activeTab.kind !== 'sub_rule' && analysis);
});

const knowledgeAdvisorSummary = computed(() => {
  const analysis = activeKnowledgeAnalysis.value;
  if (!analysis) return '';
  if (analysis.missingFields.length > 0) {
    return t('knowledgeAdvisor.missingSummary', { count: analysis.missingFields.length });
  }
  if (!analysis.hasContract) {
    return t('knowledgeAdvisor.noContractSummary');
  }
  return t('knowledgeAdvisor.readySummary');
});

const knowledgeAdvisorDetail = computed(() => {
  const analysis = activeKnowledgeAnalysis.value;
  if (!analysis) return '';
  if (analysis.missingFields.length > 0) {
    return analysis.missingFields
      .slice(0, 4)
      .map((field) => field.name)
      .join(', ');
  }
  return t('knowledgeAdvisor.detail', {
    fields: analysis.referencedFields.length,
    facts: catalogStore.facts.length,
    concepts: catalogStore.concepts.length,
  });
});

interface TerminalReturnBridge {
  childSteps: RuleSet['steps'];
  parentSteps: RuleSet['steps'];
  nextStepId: string;
  bindings: SubRuleBinding[];
  outputs: SubRuleOutput[];
}

function literalExpr(value: string | number | boolean | null): any {
  const valueType =
    value === null
      ? 'null'
      : typeof value === 'number'
        ? 'number'
        : typeof value === 'boolean'
          ? 'boolean'
          : 'string';
  return { type: 'literal', value, valueType };
}

function inferDataTypeFromValue(value: unknown): FactDataType | null {
  if (!value || typeof value !== 'object') return null;
  const expr = value as any;
  if (expr.type === 'literal') {
    if (expr.valueType === 'number' || typeof expr.value === 'number') return 'number';
    if (expr.valueType === 'boolean' || typeof expr.value === 'boolean') return 'boolean';
    if (expr.valueType === 'object') return 'object';
    return 'string';
  }
  return null;
}

function mergeDataType(left: FactDataType, right: FactDataType): FactDataType {
  if (left === right) return left;
  if (left === 'string') return right;
  if (right === 'string') return left;
  return left;
}

function normalizeKnowledgePath(path: unknown): string | null {
  if (typeof path !== 'string') return null;
  let normalized = path.trim();
  if (!normalized) return null;

  normalized = normalized.replace(/^\$\.?/, '');
  normalized = normalized.replace(/\[[^\]]+\]/g, '');
  normalized = normalized.replace(/\.$/, '');

  if (!normalized || normalized.startsWith('__ordo_')) return null;
  if (!/^[A-Za-z_][A-Za-z0-9_.]*$/.test(normalized)) return null;
  return normalized;
}

function addKnowledgeField(
  fields: Map<string, KnowledgeFieldRef>,
  path: unknown,
  dataType: FactDataType = 'string'
) {
  const name = normalizeKnowledgePath(path);
  if (!name) return;
  const existing = fields.get(name);
  if (existing) {
    existing.count += 1;
    existing.dataType = mergeDataType(existing.dataType, dataType);
    return;
  }
  fields.set(name, { name, dataType, count: 1 });
}

function addExpressionStringRefs(fields: Map<string, KnowledgeFieldRef>, expression: string) {
  const stripped = expression.replace(/"[^"]*"|'[^']*'/g, ' ');
  const reserved = new Set([
    'true',
    'false',
    'null',
    'undefined',
    'and',
    'or',
    'not',
    'in',
    'contains',
  ]);

  for (const match of stripped.matchAll(/\$?([A-Za-z_][A-Za-z0-9_.]*)/g)) {
    const name = match[1];
    const nextToken = stripped.slice((match.index ?? 0) + match[0].length).trimStart();
    if (reserved.has(name) || /^[0-9]/.test(name)) continue;
    if (nextToken.startsWith('(')) continue;
    addKnowledgeField(fields, name);
  }
}

function collectExprRefs(
  expr: unknown,
  fields: Map<string, KnowledgeFieldRef>,
  typeHint: FactDataType | null = null
) {
  if (!expr) return;
  if (typeof expr === 'string') {
    addExpressionStringRefs(fields, expr);
    return;
  }
  if (typeof expr !== 'object') return;

  const node = expr as any;
  if (node.type === 'variable') {
    addKnowledgeField(fields, node.path, typeHint ?? 'string');
    return;
  }
  if ('Field' in node) {
    addKnowledgeField(fields, node.Field, typeHint ?? 'string');
    return;
  }
  if (node.type === 'literal') return;

  if (node.type === 'binary') {
    const inferredType =
      ['gt', 'gte', 'lt', 'lte'].includes(node.op) ||
      inferDataTypeFromValue(node.left) === 'number' ||
      inferDataTypeFromValue(node.right) === 'number'
        ? 'number'
        : null;
    collectExprRefs(node.left, fields, inferredType);
    collectExprRefs(node.right, fields, inferredType);
    return;
  }

  for (const value of Object.values(node)) {
    if (Array.isArray(value)) {
      value.forEach((item) => collectExprRefs(item, fields));
    } else if (value && typeof value === 'object') {
      collectExprRefs(value, fields);
    }
  }
}

function collectConditionRefs(condition: unknown, fields: Map<string, KnowledgeFieldRef>) {
  if (!condition || typeof condition !== 'object') return;
  const node = condition as any;

  if (node.type === 'simple') {
    const numericOperator = ['gt', 'gte', 'lt', 'lte'].includes(node.operator);
    const rightType = inferDataTypeFromValue(node.right);
    const leftType = inferDataTypeFromValue(node.left);
    collectExprRefs(node.left, fields, numericOperator ? 'number' : rightType);
    collectExprRefs(node.right, fields, numericOperator ? 'number' : leftType);
    return;
  }

  if (node.type === 'logical') {
    (node.conditions ?? []).forEach((child: unknown) => collectConditionRefs(child, fields));
    return;
  }

  if (node.type === 'not') {
    collectConditionRefs(node.condition, fields);
    return;
  }

  if (node.type === 'expression') {
    if (node.parsed) collectExprRefs(node.parsed, fields);
    else if (node.expression) addExpressionStringRefs(fields, node.expression);
  }
}

function collectAssignedVars(ruleset: RuleSet): Set<string> {
  const assigned = new Set<string>();
  for (const step of ruleset.steps as any[]) {
    if (step.type === 'action') {
      for (const assignment of step.assignments ?? []) {
        const name = normalizeKnowledgePath(assignment.name);
        if (name) assigned.add(name);
      }
      for (const externalCall of step.externalCalls ?? []) {
        const name = normalizeKnowledgePath(externalCall.resultVariable);
        if (name) assigned.add(name);
      }
    }
    if (step.type === 'sub_rule') {
      for (const output of step.outputs ?? []) {
        const name = normalizeKnowledgePath(output.parentVar);
        if (name) assigned.add(name);
      }
    }
  }
  return assigned;
}

function collectRulesetInputRefs(ruleset: RuleSet): KnowledgeFieldRef[] {
  const fields = new Map<string, KnowledgeFieldRef>();
  const assignedVars = collectAssignedVars(ruleset);

  for (const step of ruleset.steps as any[]) {
    if (step.systemGenerated) continue;

    if (step.type === 'decision') {
      for (const branch of step.branches ?? []) {
        collectConditionRefs(branch.condition, fields);
      }
    }

    if (step.type === 'action') {
      for (const assignment of step.assignments ?? []) {
        collectExprRefs(assignment.value, fields);
      }
      for (const externalCall of step.externalCalls ?? []) {
        Object.values(externalCall.params ?? {}).forEach((expr) => collectExprRefs(expr, fields));
        collectExprRefs(externalCall.fallbackValue, fields);
      }
    }

    if (step.type === 'terminal') {
      collectExprRefs(step.message, fields);
      for (const output of step.output ?? []) {
        collectExprRefs(output.value, fields);
      }
    }

    if (step.type === 'sub_rule') {
      for (const binding of step.bindings ?? []) {
        collectExprRefs(binding.expr, fields);
      }
    }
  }

  return [...fields.values()]
    .filter((field) => !assignedVars.has(field.name))
    .sort((left, right) => left.name.localeCompare(right.name));
}

function variableExpr(path: string): any {
  return { type: 'variable', path };
}

function cloneExpression<T>(expr: T): T {
  return JSON.parse(JSON.stringify(expr));
}

function safeRuntimeName(value: string) {
  return (
    value
      .trim()
      .replace(/[^a-zA-Z0-9_]+/g, '_')
      .replace(/^_+|_+$/g, '') || 'value'
  );
}

function collectExprDataFields(expr: any, fields: Set<string>) {
  if (!expr || typeof expr !== 'object') return;

  if (expr.type === 'variable' || expr.type === 'field') {
    const rawPath = String(expr.path ?? expr.name ?? '').trim();
    if (!rawPath || rawPath.startsWith('$')) {
      if (rawPath.startsWith('$.')) fields.add(rawPath.slice(2));
      return;
    }
    fields.add(rawPath.startsWith('data.') ? rawPath.slice(5) : rawPath);
    return;
  }

  if (expr.type === 'binary') {
    collectExprDataFields(expr.left, fields);
    collectExprDataFields(expr.right, fields);
    return;
  }

  if (expr.type === 'unary') {
    collectExprDataFields(expr.operand, fields);
    return;
  }

  if (expr.type === 'function') {
    for (const arg of expr.args ?? []) collectExprDataFields(arg, fields);
    return;
  }

  if (expr.type === 'conditional') {
    collectExprDataFields(expr.condition, fields);
    collectExprDataFields(expr.thenExpr, fields);
    collectExprDataFields(expr.elseExpr, fields);
    return;
  }

  if (expr.type === 'array') {
    for (const item of expr.elements ?? []) collectExprDataFields(item, fields);
    return;
  }

  if (expr.type === 'object') {
    for (const value of Object.values(expr.properties ?? {})) {
      collectExprDataFields(value, fields);
    }
  }
}

function collectConditionDataFields(condition: any, fields: Set<string>) {
  if (!condition || typeof condition !== 'object') return;

  if (condition.type === 'simple') {
    collectExprDataFields(condition.left, fields);
    collectExprDataFields(condition.right, fields);
    return;
  }

  if (condition.type === 'logical' || condition.type === 'compound') {
    for (const child of condition.conditions ?? []) collectConditionDataFields(child, fields);
    return;
  }

  if (condition.type === 'not') {
    collectConditionDataFields(condition.condition, fields);
    return;
  }

  collectExprDataFields(condition, fields);
}

function collectStepDataFields(step: RulesetStep, fields: Set<string>) {
  if (step.type === 'decision') {
    for (const branch of step.branches) collectConditionDataFields(branch.condition, fields);
    return;
  }

  if (step.type === 'action') {
    for (const assignment of step.assignments ?? []) {
      collectExprDataFields(assignment.value, fields);
    }
    for (const call of step.externalCalls ?? []) {
      for (const value of Object.values(call.params ?? {})) collectExprDataFields(value, fields);
      if (call.fallbackValue) collectExprDataFields(call.fallbackValue, fields);
    }
    if (step.logging?.message) collectExprDataFields(step.logging.message, fields);
    return;
  }

  if (step.type === 'terminal') {
    if (step.message) collectExprDataFields(step.message, fields);
    for (const output of step.output ?? []) collectExprDataFields(output.value, fields);
    return;
  }

  if (step.type === 'sub_rule') {
    for (const binding of step.bindings ?? []) collectExprDataFields(binding.expr, fields);
  }
}

function inferSubRuleInputBindings(steps: RuleSet['steps']): SubRuleBinding[] {
  const fields = new Set<string>();
  for (const step of steps) collectStepDataFields(step, fields);

  return [...fields]
    .filter((field) => field && !field.startsWith('$') && !field.startsWith('item.'))
    .sort()
    .map((field) => ({ field, expr: variableExpr(field) }));
}

function mergeSubRuleBindings(
  existing: SubRuleBinding[] | undefined,
  inferred: SubRuleBinding[]
): SubRuleBinding[] | undefined {
  const byField = new Map<string, SubRuleBinding>();
  for (const binding of existing ?? []) byField.set(binding.field, binding);
  for (const binding of inferred) {
    if (!byField.has(binding.field)) byField.set(binding.field, binding);
  }
  return byField.size > 0 ? [...byField.values()] : undefined;
}

function mergeSubRuleOutputs(
  existing: SubRuleOutput[] | undefined,
  generated: SubRuleOutput[]
): SubRuleOutput[] | undefined {
  const byKey = new Map<string, SubRuleOutput>();
  for (const output of existing ?? []) byKey.set(`${output.parentVar}:${output.childVar}`, output);
  for (const output of generated) byKey.set(`${output.parentVar}:${output.childVar}`, output);
  return byKey.size > 0 ? [...byKey.values()] : undefined;
}

function isRuntimeGeneratedStep(step: RulesetStep): boolean {
  if (step.systemGenerated === 'sub_rule_runtime') return true;
  return (
    step.id.includes('__return_dispatch') ||
    step.id.includes('__return_to_parent') ||
    step.id.includes('__terminal_')
  );
}

function createTerminalReturnBridge(
  subRuleStepId: string,
  sourceSteps: RuleSet['steps'],
  position: { x: number; y: number }
): TerminalReturnBridge | null {
  const terminals = sourceSteps.filter((step): step is TerminalStep => step.type === 'terminal');
  if (terminals.length === 0) return null;

  const prefix = `__ordo_sub_${safeRuntimeName(subRuleStepId)}`;
  const terminalIdVar = `${prefix}_terminal_id`;
  const messageVar = `${prefix}_message`;
  const returnStepId = `${subRuleStepId}__return_to_parent`;
  const outputs: SubRuleOutput[] = [
    { parentVar: terminalIdVar, childVar: terminalIdVar },
    { parentVar: messageVar, childVar: messageVar },
  ];
  const outputVarByTerminal = new Map<string, string[]>();

  const childSteps = sourceSteps.map((step) => {
    if (step.type !== 'terminal') return cloneStep(step);

    const terminal = step as TerminalStep;
    const outputVars: string[] = [];
    const assignments = [
      Step.assign(terminalIdVar, literalExpr(terminal.id)),
      Step.assign(
        messageVar,
        terminal.message ? cloneExpression(terminal.message) : literalExpr('')
      ),
    ];

    for (const [index, output] of (terminal.output ?? []).entries()) {
      const outputVar = `${prefix}_${safeRuntimeName(terminal.id)}_${safeRuntimeName(
        output.name
      )}_${index}`;
      outputVars.push(outputVar);
      outputs.push({ parentVar: outputVar, childVar: outputVar });
      assignments.push(Step.assign(outputVar, output.value));
    }
    outputVarByTerminal.set(terminal.id, outputVars);

    return Step.action({
      id: terminal.id,
      name: terminal.name,
      description: terminal.description,
      assignments,
      nextStepId: returnStepId,
      position: terminal.position,
      systemGenerated: 'sub_rule_runtime',
    });
  });

  childSteps.push(
    Step.terminal({
      id: returnStepId,
      name: t('subRules.returnParent'),
      code: 'OK',
      position: { x: position.x + 260, y: position.y },
      systemGenerated: 'sub_rule_runtime',
    })
  );

  const parentTerminals = terminals.map((terminal, index) => {
    const outputVars = outputVarByTerminal.get(terminal.id) ?? [];
    return Step.terminal({
      id: `${subRuleStepId}__terminal_${safeRuntimeName(terminal.id)}`,
      name: terminal.name,
      description: terminal.description,
      code: terminal.code,
      message: terminal.message ? cloneExpression(terminal.message) : undefined,
      output: (terminal.output ?? []).map((output, outputIndex) => ({
        name: output.name,
        value: variableExpr(`$${outputVars[outputIndex]}`),
      })),
      position: {
        x: position.x + 260,
        y: position.y + index * 120,
      },
      systemGenerated: 'sub_rule_runtime',
    });
  });

  if (parentTerminals.length === 1) {
    return {
      childSteps,
      parentSteps: parentTerminals,
      nextStepId: parentTerminals[0].id,
      bindings: inferSubRuleInputBindings(sourceSteps),
      outputs,
    };
  }

  const dispatcherId = `${subRuleStepId}__return_dispatch`;
  const dispatcher = Step.decision({
    id: dispatcherId,
    name: t('subRules.returnDispatcher'),
    branches: terminals.slice(1).map((terminal, index) =>
      Step.branch({
        id: `${dispatcherId}_b_${index}`,
        label: terminal.code,
        condition: {
          type: 'simple',
          left: variableExpr(`$${terminalIdVar}`),
          operator: 'eq',
          right: literalExpr(terminal.id),
        },
        nextStepId: `${subRuleStepId}__terminal_${safeRuntimeName(terminal.id)}`,
      })
    ),
    defaultNextStepId: parentTerminals[0].id,
    position: { x: position.x + 220, y: position.y },
    systemGenerated: 'sub_rule_runtime',
  });

  return {
    childSteps,
    parentSteps: [dispatcher, ...parentTerminals],
    nextStepId: dispatcherId,
    bindings: inferSubRuleInputBindings(sourceSteps),
    outputs,
  };
}

function subRuleDraftCacheKey(scope: SubRuleExecutionRef['scope'], name: string) {
  return `${scope}:${name}`;
}

function collectStepSubRuleRefs(steps: RuleSet['steps']): SubRuleExecutionRef[] {
  const refs = new Map<string, SubRuleExecutionRef>();

  for (const step of steps) {
    if (step.type !== 'sub_rule') continue;
    const subRuleStep = step as SubRuleStep;
    const refName = subRuleStep.refName?.trim();
    if (!refName) continue;

    const assetName = subRuleStep.assetRef?.name?.trim() || refName;
    const scope = subRuleStep.assetRef?.scope ?? 'project';
    const key = `${scope}:${assetName}:${refName}`;
    refs.set(key, { refName, assetName, scope });
  }

  return [...refs.values()];
}

function getOpenSubRuleDraft(ref: SubRuleExecutionRef): RuleSet | null {
  const byAssetName = projectStore.openTabs.find((tab) => tab.name === `§${ref.assetName}`);
  if (byAssetName?.kind === 'sub_rule') return byAssetName.ruleset;

  const byRefName = projectStore.openTabs.find((tab) => tab.name === `§${ref.refName}`);
  return byRefName?.kind === 'sub_rule' ? byRefName.ruleset : null;
}

function getSubRuleDraftForExecution(ref: SubRuleExecutionRef): RuleSet | null {
  const openDraft = getOpenSubRuleDraft(ref);
  if (openDraft) return openDraft;

  if (ref.scope === 'org') {
    return (
      subRuleDraftCache.value[subRuleDraftCacheKey('org', ref.assetName)] ??
      subRuleDraftCache.value[subRuleDraftCacheKey('org', ref.refName)] ??
      null
    );
  }

  return (
    subRuleDraftCache.value[subRuleDraftCacheKey('project', ref.assetName)] ??
    subRuleDraftCache.value[subRuleDraftCacheKey('project', ref.refName)] ??
    subRuleDraftCache.value[subRuleDraftCacheKey('org', ref.assetName)] ??
    subRuleDraftCache.value[subRuleDraftCacheKey('org', ref.refName)] ??
    null
  );
}

function subRuleGraphFromRuleset(ruleset: RuleSet, fallback?: SubRuleGraph): SubRuleGraph {
  return {
    entryStep: ruleset.startStepId,
    steps: cloneRuleset(ruleset).steps,
    inputSchema: ruleset.config.inputSchema ?? fallback?.inputSchema ?? [],
    outputSchema: ruleset.config.outputSchema ?? fallback?.outputSchema ?? [],
  };
}

function mergeExecutableSubRulesFromSteps(
  steps: RuleSet['steps'],
  subRules: Record<string, SubRuleGraph>,
  depth: number,
  stack: Set<string>
) {
  if (depth >= 8) return;

  for (const ref of collectStepSubRuleRefs(steps)) {
    const stackKey = `${ref.scope}:${ref.assetName}:${ref.refName}`;
    if (stack.has(stackKey)) continue;

    const draft = getSubRuleDraftForExecution(ref);
    const existingGraph = subRules[ref.refName];
    if (draft) {
      stack.add(stackKey);
      const executableChild = buildExecutableRuleset(draft, depth + 1, stack);
      Object.assign(subRules, executableChild.subRules ?? {});
      subRules[ref.refName] = subRuleGraphFromRuleset(executableChild, existingGraph);
      stack.delete(stackKey);
      continue;
    }

    if (existingGraph) {
      stack.add(stackKey);
      mergeExecutableSubRulesFromSteps(existingGraph.steps, subRules, depth + 1, stack);
      stack.delete(stackKey);
    }
  }
}

function buildExecutableRuleset(ruleset: RuleSet, depth = 0, stack = new Set<string>()): RuleSet {
  const executable = stripRuntimeGeneratedArtifacts(ruleset);
  const subRules: Record<string, SubRuleGraph> = { ...(executable.subRules ?? {}) };

  mergeExecutableSubRulesFromSteps(executable.steps, subRules, depth, stack);
  repairTerminalReturningSubRuleSteps(executable, subRules);

  return {
    ...executable,
    ...(Object.keys(subRules).length > 0 ? { subRules } : {}),
  };
}

function repairTerminalReturningSubRuleSteps(
  ruleset: RuleSet,
  subRules: Record<string, SubRuleGraph>
) {
  const stepIds = new Set(ruleset.steps.map((step) => step.id));
  const appendedSteps: RuleSet['steps'] = [];

  ruleset.steps = ruleset.steps.map((step) => {
    if (step.type !== 'sub_rule') return step;

    const subRuleStep = step as SubRuleStep;
    const shouldPropagateTerminal =
      subRuleStep.returnPolicy === 'propagate_terminal' ||
      !subRuleStep.nextStepId ||
      !stepIds.has(subRuleStep.nextStepId);
    if (!shouldPropagateTerminal) return subRuleStep;

    const graph = subRules[subRuleStep.refName];
    if (!graph?.steps.some((childStep) => childStep.type === 'terminal')) return subRuleStep;

    const bridge = createTerminalReturnBridge(subRuleStep.id, graph.steps, {
      x: subRuleStep.position?.x ?? 0,
      y: subRuleStep.position?.y ?? 0,
    });
    if (!bridge) return subRuleStep;

    const bridgedRefName = `${subRuleStep.refName}__${safeRuntimeName(
      subRuleStep.id
    )}_terminal_return`;
    subRules[bridgedRefName] = {
      ...graph,
      steps: bridge.childSteps,
    };
    appendedSteps.push(...bridge.parentSteps);
    for (const parentStep of bridge.parentSteps) stepIds.add(parentStep.id);

    return {
      ...subRuleStep,
      refName: bridgedRefName,
      returnPolicy: 'continue',
      nextStepId: bridge.nextStepId,
      bindings: mergeSubRuleBindings(subRuleStep.bindings, bridge.bindings),
      outputs: mergeSubRuleOutputs(subRuleStep.outputs, bridge.outputs),
    };
  });

  if (appendedSteps.length > 0) {
    ruleset.steps.push(...appendedSteps);
  }
}

function collectMissingExecutionSubRules(
  ruleset: RuleSet,
  missing = new Map<string, SubRuleExecutionRef>(),
  visited = new Set<string>(),
  depth = 0
) {
  if (depth >= 8) return missing;

  const inlineSubRules = ruleset.subRules ?? {};
  for (const ref of collectStepSubRuleRefs(ruleset.steps)) {
    const key = `${ref.scope}:${ref.assetName}:${ref.refName}`;
    if (visited.has(key)) continue;
    visited.add(key);

    const draft = getSubRuleDraftForExecution(ref);
    const inlineGraph = inlineSubRules[ref.refName];

    if (draft) {
      collectMissingExecutionSubRules(draft, missing, visited, depth + 1);
      continue;
    }

    if (inlineGraph) {
      collectMissingExecutionSubRules(
        {
          config: ruleset.config,
          startStepId: inlineGraph.entryStep,
          steps: inlineGraph.steps,
          subRules: inlineSubRules,
        },
        missing,
        visited,
        depth + 1
      );
      continue;
    }

    missing.set(key, ref);
  }

  return missing;
}

const activeExecutableRulesetResult = computed<{
  ruleset: RuleSet | null;
  error: string | null;
}>(() => {
  const tab = projectStore.activeTab;
  if (!tab) return { ruleset: null, error: null };

  try {
    return {
      ruleset: materializeConceptsForExecution(
        buildExecutableRuleset(tab.ruleset),
        catalogStore.concepts
      ),
      error: null,
    };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return {
      ruleset: null,
      error: t('editor.conceptMaterializationError', { message }),
    };
  }
});

const activeExecutableRuleset = computed(() => activeExecutableRulesetResult.value.ruleset);
const conceptExecutionError = computed(() => activeExecutableRulesetResult.value.error);
async function fetchSubRuleDraftForExecution(ref: SubRuleExecutionRef) {
  if (!auth.token || !orgId.value || !projectId.value) return;
  if (getSubRuleDraftForExecution(ref)) return;

  let asset;
  if (ref.scope === 'org') {
    asset = await subRuleApi.getOrg(auth.token, orgId.value, ref.assetName);
  } else {
    try {
      asset = await subRuleApi.getProject(auth.token, orgId.value, projectId.value, ref.assetName);
    } catch (error: any) {
      if (error?.status !== 404) throw error;
      asset = await subRuleApi.getOrg(auth.token, orgId.value, ref.assetName);
    }
  }

  const draft = normalizeRuleset(asset.draft, asset.name);
  subRuleDraftCache.value = {
    ...subRuleDraftCache.value,
    [subRuleDraftCacheKey(asset.scope, asset.name)]: draft,
    [subRuleDraftCacheKey(ref.scope, ref.assetName)]: draft,
  };
}

async function hydrateActiveExecutionSubRules() {
  const tab = projectStore.activeTab;
  if (!tab || !auth.token) return;

  const seq = ++subRuleHydrationSeq.value;
  subRuleHydrationLoading.value = true;
  subRuleHydrationError.value = null;

  try {
    for (let depth = 0; depth < 8; depth += 1) {
      const missing = [...collectMissingExecutionSubRules(tab.ruleset).values()];
      if (missing.length === 0) break;

      await Promise.all(missing.map((ref) => fetchSubRuleDraftForExecution(ref)));
      if (seq !== subRuleHydrationSeq.value) return;
    }

    const unresolved = [...collectMissingExecutionSubRules(tab.ruleset).values()];
    if (unresolved.length > 0) {
      subRuleHydrationError.value = `Missing SubRules: ${unresolved
        .map((ref) => ref.refName)
        .join(', ')}`;
    }
  } catch (error: any) {
    subRuleHydrationError.value = error?.message ?? t('subRules.loadFailed');
  } finally {
    if (seq === subRuleHydrationSeq.value) {
      subRuleHydrationLoading.value = false;
    }
  }
}

watch(
  () => [
    showExecution.value,
    projectStore.activeTabName,
    projectStore.activeTab ? JSON.stringify(projectStore.activeTab.ruleset) : '',
  ],
  ([visible]) => {
    if (visible) void hydrateActiveExecutionSubRules();
  }
);

function getStepOutgoingIds(step: RulesetStep): string[] {
  switch (step.type) {
    case 'decision':
      return [...step.branches.map((branch) => branch.nextStepId), step.defaultNextStepId].filter(
        Boolean
      );
    case 'action':
    case 'sub_rule':
      return step.nextStepId ? [step.nextStepId] : [];
    case 'terminal':
    default:
      return [];
  }
}

function buildRulesetGraph(ruleset: RuleSet) {
  const stepMap = new Map(ruleset.steps.map((step) => [step.id, step]));
  const edges: RulesetGraphEdge[] = [];
  const incoming = new Map<string, RulesetGraphEdge[]>();
  const outgoing = new Map<string, RulesetGraphEdge[]>();

  for (const step of ruleset.steps) {
    incoming.set(step.id, []);
    outgoing.set(step.id, []);
  }

  for (const step of ruleset.steps) {
    for (const target of getStepOutgoingIds(step)) {
      if (!stepMap.has(target)) continue;
      const edge = { source: step.id, target };
      edges.push(edge);
      outgoing.get(step.id)?.push(edge);
      incoming.get(target)?.push(edge);
    }
  }

  return { stepMap, edges, incoming, outgoing };
}

function validateSubRuleCandidate(
  ruleset: RuleSet,
  stepIds: string[]
): SubRuleCandidateValidation | null {
  const selectedStepIds = new Set(stepIds);
  if (selectedStepIds.size < 2) return null;

  const graph = buildRulesetGraph(ruleset);
  const selectedSteps = ruleset.steps.filter((step) => selectedStepIds.has(step.id));
  if (selectedSteps.length !== selectedStepIds.size) return null;
  if (selectedSteps.some((step) => step.type === 'sub_rule' || isRuntimeGeneratedStep(step))) {
    return null;
  }

  const internalEdges = graph.edges.filter(
    (edge) => selectedStepIds.has(edge.source) && selectedStepIds.has(edge.target)
  );
  const externalIncomingEdges = graph.edges.filter(
    (edge) => !selectedStepIds.has(edge.source) && selectedStepIds.has(edge.target)
  );
  const externalOutgoingEdges = graph.edges.filter(
    (edge) => selectedStepIds.has(edge.source) && !selectedStepIds.has(edge.target)
  );

  const incomingTargets = new Set(externalIncomingEdges.map((edge) => edge.target));
  if (incomingTargets.size > 1) return null;

  const internalIncomingTargets = new Set(internalEdges.map((edge) => edge.target));
  let entryId: string | undefined;
  if (incomingTargets.size === 1) {
    entryId = [...incomingTargets][0];
  } else if (selectedStepIds.has(ruleset.startStepId)) {
    entryId = ruleset.startStepId;
  } else {
    const rootSteps = selectedSteps.filter((step) => !internalIncomingTargets.has(step.id));
    if (rootSteps.length !== 1) return null;
    entryId = rootSteps[0].id;
  }

  const reachable = new Set<string>();
  const stack = [entryId];
  while (stack.length > 0) {
    const current = stack.pop()!;
    if (reachable.has(current)) continue;
    reachable.add(current);
    for (const edge of internalEdges) {
      if (edge.source === current && !reachable.has(edge.target)) {
        stack.push(edge.target);
      }
    }
  }
  if (reachable.size !== selectedSteps.length) return null;

  const exitTargets = new Set(externalOutgoingEdges.map((edge) => edge.target));
  if (exitTargets.size > 1) return null;

  const hasTerminal = selectedSteps.some((step) => step.type === 'terminal');
  if (hasTerminal && externalOutgoingEdges.length > 0) return null;
  if (!hasTerminal && externalOutgoingEdges.length === 0) return null;

  return {
    entryId,
    exitTargetId: exitTargets.size === 1 ? [...exitTargets][0] : undefined,
  };
}

function collectDownstreamRegion(ruleset: RuleSet, startStepId: string, limit = 10): string[] {
  const graph = buildRulesetGraph(ruleset);
  const selected = new Set<string>([startStepId]);
  const queue = [...(graph.outgoing.get(startStepId) ?? []).map((edge) => edge.target)];

  while (queue.length > 0 && selected.size < limit) {
    const current = queue.shift()!;
    if (selected.has(current) || !graph.stepMap.has(current)) continue;

    const hasOutsideIncoming = (graph.incoming.get(current) ?? []).some(
      (edge) => !selected.has(edge.source)
    );
    if (hasOutsideIncoming) continue;

    selected.add(current);
    const step = graph.stepMap.get(current);
    if (!step || step.type === 'terminal') continue;

    for (const edge of graph.outgoing.get(current) ?? []) {
      if (!selected.has(edge.target)) queue.push(edge.target);
    }
  }

  return ruleset.steps.map((step) => step.id).filter((id) => selected.has(id));
}

function collectLinearRegion(ruleset: RuleSet, startStepId: string, limit = 8): string[] {
  const graph = buildRulesetGraph(ruleset);
  const selected = new Set<string>([startStepId]);
  let current = startStepId;

  while (selected.size < limit) {
    const outgoingEdges = graph.outgoing.get(current) ?? [];
    if (outgoingEdges.length !== 1) break;

    const next = outgoingEdges[0].target;
    if (selected.has(next) || !graph.stepMap.has(next)) break;

    const incomingEdges = graph.incoming.get(next) ?? [];
    if (incomingEdges.length !== 1) break;

    selected.add(next);
    const nextStep = graph.stepMap.get(next);
    if (!nextStep || nextStep.type === 'terminal') break;
    current = next;
  }

  return ruleset.steps.map((step) => step.id).filter((id) => selected.has(id));
}

function analyzeSubRuleSuggestions(ruleset: RuleSet): SubRuleSuggestion[] {
  const graph = buildRulesetGraph(ruleset);
  const suggestions: SubRuleSuggestion[] = [];
  const seen = new Set<string>();

  function pushSuggestion(
    kind: SubRuleSuggestion['kind'],
    title: string,
    description: string,
    stepIds: string[],
    score: number
  ) {
    const candidateIds = ruleset.steps
      .map((step) => step.id)
      .filter((id) => stepIds.includes(id) && graph.stepMap.has(id));
    const validation = validateSubRuleCandidate(ruleset, candidateIds);
    if (!validation) return;

    const key = candidateIds.slice().sort().join('|');
    if (seen.has(key)) return;
    seen.add(key);

    const entryStep = graph.stepMap.get(validation.entryId);
    suggestions.push({
      id: `${kind}:${key}`,
      kind,
      title,
      description,
      stepIds: candidateIds,
      entryStepId: validation.entryId,
      entryName: entryStep?.name ?? validation.entryId,
      stepCount: candidateIds.length,
      score: score + candidateIds.length,
    });
  }

  for (const group of ruleset.groups ?? []) {
    if (group.stepIds.length < 2) continue;
    pushSuggestion(
      'group',
      t('subRules.suggestionGroupTitle', { name: group.name }),
      group.description || t('subRules.suggestionGroupDesc'),
      group.stepIds,
      90
    );
  }

  for (const step of ruleset.steps) {
    if (isRuntimeGeneratedStep(step)) continue;
    if (step.type === 'decision' && step.branches.length >= 2) {
      const region = collectDownstreamRegion(ruleset, step.id);
      if (region.length >= 3) {
        pushSuggestion(
          'decision',
          t('subRules.suggestionDecisionTitle', { name: step.name }),
          t('subRules.suggestionDecisionDesc', { count: region.length }),
          region,
          75
        );
      }
    }
  }

  for (const step of ruleset.steps) {
    if (step.type === 'terminal' || step.type === 'sub_rule' || isRuntimeGeneratedStep(step))
      continue;

    const incomingEdges = graph.incoming.get(step.id) ?? [];
    if (incomingEdges.length === 1) {
      const previousOutgoing = graph.outgoing.get(incomingEdges[0].source) ?? [];
      if (previousOutgoing.length === 1) continue;
    }

    const region = collectLinearRegion(ruleset, step.id);
    if (region.length >= 3) {
      pushSuggestion(
        'chain',
        t('subRules.suggestionChainTitle', { name: step.name }),
        t('subRules.suggestionChainDesc', { count: region.length }),
        region,
        55
      );
    }
  }

  return suggestions.sort((a, b) => b.score - a.score);
}

function cloneStep(step: RulesetStep): RulesetStep {
  return JSON.parse(JSON.stringify(step));
}

function retargetStepNext(step: RulesetStep, fromIds: Set<string>, targetId: string): RulesetStep {
  const cloned = cloneStep(step);

  switch (cloned.type) {
    case 'decision':
      return {
        ...cloned,
        branches: cloned.branches.map((branch) => ({
          ...branch,
          nextStepId: fromIds.has(branch.nextStepId) ? targetId : branch.nextStepId,
        })),
        defaultNextStepId: fromIds.has(cloned.defaultNextStepId)
          ? targetId
          : cloned.defaultNextStepId,
      } as RulesetStep;
    case 'action':
    case 'sub_rule':
      return {
        ...cloned,
        nextStepId:
          cloned.nextStepId && fromIds.has(cloned.nextStepId) ? targetId : cloned.nextStepId,
      } as RulesetStep;
    default:
      return cloned;
  }
}

function createSuggestedSubRuleExtractionPayload(
  ruleset: RuleSet,
  suggestion: SubRuleSuggestion
): ExtractSubRulePayload | null {
  const validation = validateSubRuleCandidate(ruleset, suggestion.stepIds);
  if (!validation) return null;

  const selectedIds = new Set(suggestion.stepIds);
  const selectedSteps = ruleset.steps.filter((step) => selectedIds.has(step.id));
  if (selectedSteps.length !== selectedIds.size) return null;

  const entryStep = selectedSteps.find((step) => step.id === validation.entryId);
  if (!entryStep) return null;

  const suggestedName = sanitizeAssetName(
    `${ruleset.config.name}_${entryStep.name || entryStep.id}`
  );
  const displayName = entryStep.name || t('step.subRule');
  const subRuleStepId = generateId('step');
  const exitTargetId = validation.exitTargetId;
  const returnStepId = exitTargetId ? generateId('return') : undefined;
  const outsideTargets = exitTargetId && returnStepId ? new Set([exitTargetId]) : new Set<string>();
  const minX = Math.min(...selectedSteps.map((step) => step.position?.x ?? 0));
  const minY = Math.min(...selectedSteps.map((step) => step.position?.y ?? 0));

  const childSteps = selectedSteps.map((step) =>
    returnStepId ? retargetStepNext(step, outsideTargets, returnStepId) : cloneStep(step)
  );

  if (returnStepId) {
    childSteps.push(
      Step.terminal({
        id: returnStepId,
        name: t('subRules.returnParent'),
        code: 'OK',
        position: {
          x: Math.max(...selectedSteps.map((step) => step.position?.x ?? 0)) + 240,
          y:
            selectedSteps.reduce((sum, step) => sum + (step.position?.y ?? 0), 0) /
            Math.max(selectedSteps.length, 1),
        },
        systemGenerated: 'sub_rule_runtime',
      })
    );
  }

  const draft: RuleSet = {
    config: {
      ...ruleset.config,
      name: suggestedName,
      version: '0.1.0',
      description: t('subRules.extractedDescription', { count: selectedSteps.length }),
      metadata: {
        ...(ruleset.config.metadata ?? {}),
        extractedFrom: ruleset.config.name,
        extractedAt: new Date().toISOString(),
      },
    },
    startStepId: validation.entryId,
    steps: childSteps,
    ...(ruleset.subRules ? { subRules: cloneRuleset(ruleset).subRules } : {}),
    groups: ruleset.groups
      ?.map((group) => ({
        ...group,
        stepIds: group.stepIds.filter((stepId) => selectedIds.has(stepId)),
      }))
      .filter((group) => group.stepIds.length > 0),
  };

  const subRuleStep = Step.subRule({
    id: subRuleStepId,
    name: displayName,
    refName: suggestedName,
    assetRef: {
      scope: 'project',
      name: suggestedName,
    },
    bindings: mergeSubRuleBindings(undefined, inferSubRuleInputBindings(selectedSteps)),
    returnPolicy: exitTargetId ? 'continue' : 'propagate_terminal',
    nextStepId: exitTargetId ?? '',
    position: { x: minX, y: minY },
  });

  const firstSelectedIndex = ruleset.steps.findIndex((step) => selectedIds.has(step.id));
  const parentSteps = ruleset.steps
    .filter((step) => !selectedIds.has(step.id))
    .map((step) => retargetStepNext(step, selectedIds, subRuleStepId));
  parentSteps.splice(Math.max(firstSelectedIndex, 0), 0, subRuleStep);

  const parentRuleset: RuleSet = {
    ...cloneRuleset(ruleset),
    startStepId: selectedIds.has(ruleset.startStepId) ? subRuleStepId : ruleset.startStepId,
    steps: parentSteps,
    groups: ruleset.groups?.map((group) => {
      const nextStepIds = group.stepIds.filter((stepId) => !selectedIds.has(stepId));
      if (group.stepIds.some((stepId) => selectedIds.has(stepId))) {
        nextStepIds.push(subRuleStepId);
      }
      return {
        ...group,
        stepIds: Array.from(new Set(nextStepIds)),
      };
    }),
  };

  return {
    suggestedName,
    displayName,
    subRuleStepId,
    selectedStepCount: selectedSteps.length,
    draft,
    parentRuleset,
  };
}

function requestSuggestedSubRuleExtraction(suggestion: SubRuleSuggestion) {
  if (!canEdit.value || activeSubRuleName.value) return;

  pendingSubRuleSuggestionId.value = suggestion.id;
  const tab = projectStore.activeTab;
  if (!tab) return;

  const payload = createSuggestedSubRuleExtractionPayload(tab.ruleset, suggestion);
  if (!payload) {
    pendingSubRuleSuggestionId.value = null;
    MessagePlugin.warning(t('subRules.suggestionsDesc'));
    return;
  }

  setEditorMode('flow');
  handleExtractSubRule(payload);
}

function handleExtractSubRuleInvalid(reason: string) {
  pendingSubRuleSuggestionId.value = null;
  MessagePlugin.warning(reason);
}

// ── Table support ──────────────────────────────────────────────────────────────
const decisionTables = ref<Record<string, DecisionTable>>({});

const activeDecisionTable = computed(() => {
  const tab = projectStore.activeTab;
  if (!tab) return null;
  return decisionTables.value[tab.name] ?? null;
});

function handleTableChange(table: DecisionTable) {
  const tab = projectStore.activeTab;
  if (!tab) return;
  decisionTables.value[tab.name] = table;

  // A table with an unsupported hit policy can be edited but has no steps to run.
  // Saving refuses it, so the steps left from before never reach the server.
  const compiled = isSupportedHitPolicy(table.hitPolicy) ? compileTableToSteps(table) : {};

  const nextRuleset: RuleSet = {
    ...tab.ruleset,
    ...compiled,
    config: {
      ...tab.ruleset.config,
      metadata: {
        ...(tab.ruleset.config.metadata ?? {}),
        _table: JSON.stringify(table),
      },
    },
  };

  updateRulesetState(tab.name, nextRuleset);
  scheduleEditHistoryEntry(tab.name, nextRuleset, t('historyPanel.actionEditTable'));
}

// ── Lifecycle ──────────────────────────────────────────────────────────────────
onMounted(async () => {
  if (!projectStore.currentProject || projectStore.currentProject.id !== projectId.value) {
    const project = projectStore.projects.find((p) => p.id === projectId.value);
    if (project) {
      await projectStore.selectProject(project);
    }
  }
  await projectStore.fetchRulesets();
  await rbacStore.fetchRoles(orgId.value);
  await rbacStore.fetchMyRoles(orgId.value);
  await environmentStore.fetchEnvironments(orgId.value, projectId.value);
  await refreshSubRuleAssets();

  // Open ruleset or sub-rule from URL param
  if (rulesetNameParam.value) {
    await openTabFromParam(rulesetNameParam.value);
  } else if (projectStore.rulesets.length > 0 && projectStore.openTabs.length === 0) {
    await openRuleset(projectStore.rulesets[0].name);
  }
});

async function openTabFromParam(name: string) {
  if (name.startsWith('§')) {
    const refName = name.slice(1);
    try {
      await projectStore.openSubRule(refName, 'project');
      tabModes.set(name, 'flow');
    } catch {
      await openRuleset(projectStore.rulesets[0]?.name ?? '');
    }
  } else {
    await openRuleset(name);
  }
}

watch(
  () => rulesetNameParam.value,
  async (name) => {
    if (name) await openTabFromParam(name);
  }
);

function onKeydown(e: KeyboardEvent) {
  const key = e.key.toLowerCase();
  const isPrimary = e.ctrlKey || e.metaKey;

  if (!isPrimary) return;

  if (key === 's') {
    e.preventDefault();
    if (projectStore.activeTab) handleSave(projectStore.activeTab.name);
    return;
  }

  if (key === 'z') {
    e.preventDefault();
    if (e.shiftKey) {
      redoHistory();
    } else {
      undoHistory();
    }
    return;
  }

  if (key === 'y') {
    e.preventDefault();
    redoHistory();
  }
}

function onDocumentPointerDown(event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  if (!target?.closest('.knowledge-dock') && !target?.closest('.knowledge-dock__panel')) {
    showKnowledgeAdvisorPanel.value = false;
  }
}

function toggleKnowledgeAdvisorPanel() {
  showKnowledgeAdvisorPanel.value = !showKnowledgeAdvisorPanel.value;
}

const visibleRulesets = computed(() => {
  const query = ruleFilter.value.trim().toLowerCase();
  return projectStore.rulesets.filter((rs) => !query || rs.name.toLowerCase().includes(query));
});

function closeRuleListOnNarrow() {
  if (window.matchMedia('(max-width: 1080px)').matches) showRuleList.value = false;
}

const MODES = ['form', 'flow', 'table'] as const;

// Less frequent actions share one menu; everything used daily stays on the bar.
const moreOptions = computed(() => {
  const options: { content: string; value: string; theme?: 'error'; divider?: boolean }[] = [
    { content: t('menuBar.history'), value: 'history' },
    { content: t('ai.title'), value: 'ai' },
  ];
  if (canEdit.value) {
    for (const item of activeSubRuleSuggestions.value) {
      options.push({
        content: t('workbench.extract', { name: item.entryName, count: item.stepCount }),
        value: `extract:${item.id}`,
      });
    }
  }
  if (canAdmin.value && projectStore.activeTab?.kind !== 'sub_rule') {
    options[options.length - 1].divider = true;
    options.push({ content: t('editor.deleteTitle'), value: 'delete', theme: 'error' });
  }
  return options;
});

function onMore(value: string) {
  if (value === 'history') {
    showHistoryPanel.value = !showHistoryPanel.value;
    historyPanelCollapsed.value = false;
  } else if (value === 'ai') {
    showAiPanel.value = !showAiPanel.value;
  } else if (value === 'delete') {
    if (projectStore.activeTab) handleDeleteRuleset(projectStore.activeTab.name);
  } else if (value.startsWith('extract:')) {
    const id = value.slice('extract:'.length);
    const suggestion = activeSubRuleSuggestions.value.find((item) => item.id === id);
    if (suggestion) requestSuggestedSubRuleExtraction(suggestion);
  }
}

async function saveRunAsCase(payload: { input: Record<string, unknown>; code: string }) {
  const tab = projectStore.activeTab;
  if (!tab) return;
  try {
    await testStore.createTest(projectId.value, tab.name, {
      name: `${payload.code} · ${new Date().toLocaleTimeString()}`,
      input: payload.input,
      expect: { code: payload.code },
    });
    MessagePlugin.success(t('workbench.caseSaved'));
  } catch (error: any) {
    MessagePlugin.error(error.message || t('editor.saveFailed'));
  }
}

onMounted(() => document.addEventListener('keydown', onKeydown));
onUnmounted(() => document.removeEventListener('keydown', onKeydown));
onMounted(() => document.addEventListener('mousedown', onDocumentPointerDown));
onUnmounted(() => document.removeEventListener('mousedown', onDocumentPointerDown));

// ── Actions ───────────────────────────────────────────────────────────────────
async function openRuleset(name: string, preferredMode?: 'form' | 'flow' | 'table') {
  try {
    await projectStore.openRuleset(name);
    const tab = projectStore.openTabs.find((t) => t.name === name);
    if (tab) {
      syncDecisionTableFromRuleset(name, tab.ruleset);
      editorMode.value = preferredMode ?? tabModes.get(name) ?? defaultModeFor(tab.ruleset);
      await ensureHistoryLoaded(name, tab.ruleset);
    }
    tabModes.set(name, editorMode.value);
    router.replace(`${projectBase.value}/editor/${encodeURIComponent(name)}`);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('editor.loadFailed'));
  }
}

// Only rulesets authored as a decision table open in table mode. A flow that
// merely happens to decompile into a table (e.g. a fresh decision -> terminal
// pair, or a template graph) stays a flow, since editing it as a table would
// rewrite the graph.
function defaultModeFor(rs: RuleSet): 'form' | 'table' {
  return rs.config.metadata?._table && canBeTable(rs) ? 'table' : 'form';
}

function canBeTable(rs: RuleSet): boolean {
  try {
    return !!decompileStepsToTable(rs.steps, rs.startStepId);
  } catch {
    return false;
  }
}

function handleRulesetChange(ruleset: RuleSet) {
  applyRulesetChange(ruleset);
}

function stripDecisionTableMetadata(ruleset: RuleSet): RuleSet {
  if (!ruleset.config.metadata?._table) return ruleset;

  const metadata = { ...ruleset.config.metadata };
  delete metadata._table;
  return {
    ...ruleset,
    config: {
      ...ruleset.config,
      metadata,
    },
  };
}

function applyRulesetChange(ruleset: RuleSet, actionOverride?: string) {
  const tab = projectStore.activeTab;
  if (!tab) return;

  // Auto-layout and canvas preferences aren't edits worth an undo step, and they
  // must not turn a decision table into a plain flow.
  const layoutOnly =
    !actionOverride && rulesetContentKey(tab.ruleset) === rulesetContentKey(ruleset);
  const incomingRuleset =
    editorMode.value === 'flow' && !layoutOnly ? stripDecisionTableMetadata(ruleset) : ruleset;
  const { ruleset: normalizedRuleset, refsToCreate } = normalizeSubRuleReferences(
    tab.name,
    incomingRuleset
  );
  const action = actionOverride ?? buildHistoryAction(tab.ruleset, normalizedRuleset);
  updateRulesetState(tab.name, normalizedRuleset);
  if (!layoutOnly) scheduleEditHistoryEntry(tab.name, normalizedRuleset, action);

  for (const refName of refsToCreate) {
    void ensureProjectSubRuleAsset(refName);
  }
}

function makeUniqueProjectSubRuleName(baseName: string) {
  const base = sanitizeAssetName(baseName);
  const names = new Set(
    subRuleAssets.value.filter((asset) => asset.scope === 'project').map((asset) => asset.name)
  );
  if (!names.has(base)) return base;

  let suffix = 2;
  while (names.has(`${base}_${suffix}`)) {
    suffix += 1;
  }
  return `${base}_${suffix}`;
}

function hasAnySubRuleAsset(name: string) {
  return subRuleAssets.value.some((asset) => asset.name === name);
}

function handleExtractSubRule(payload: ExtractSubRulePayload) {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind === 'sub_rule') return;

  pendingSubRuleSuggestionId.value = null;
  const name = makeUniqueProjectSubRuleName(payload.suggestedName);
  extractSubRuleState.value = {
    parentTabName: tab.name,
    payload,
    name,
    displayName: payload.displayName,
    description: t('subRules.extractedDescription', { count: payload.selectedStepCount }),
  };
}

function retargetExtractedSubRuleStep(
  ruleset: RuleSet,
  subRuleStepId: string,
  name: string,
  displayName: string
): RuleSet {
  return {
    ...ruleset,
    steps: ruleset.steps.map((step) => {
      if (step.id !== subRuleStepId || step.type !== 'sub_rule') return step;
      const subRuleStep = step as SubRuleStep;
      return {
        ...subRuleStep,
        name: displayName || name,
        refName: name,
        assetRef: {
          scope: 'project' as const,
          name,
        },
      };
    }),
  };
}

function inlineExtractedSubRule(
  parentRuleset: RuleSet,
  name: string,
  draft: RuleSet,
  previousName?: string
): RuleSet {
  const subRules = { ...(parentRuleset.subRules ?? {}) };
  if (previousName && previousName !== name) {
    delete subRules[previousName];
  }

  subRules[name] = {
    entryStep: draft.startStepId,
    steps: cloneRuleset(draft).steps,
    inputSchema: draft.config.inputSchema ?? [],
    outputSchema: draft.config.outputSchema ?? [],
  };

  return {
    ...parentRuleset,
    subRules,
  };
}

async function confirmExtractSubRule() {
  const state = extractSubRuleState.value;
  if (!state || !auth.token) return;

  const name = sanitizeAssetName(state.name);
  if (!name) {
    MessagePlugin.warning(t('subRules.nameRequired'));
    return;
  }
  if (!subRuleAssetsLoaded.value) {
    await refreshSubRuleAssets();
  }
  if (hasAnySubRuleAsset(name)) {
    MessagePlugin.warning(t('subRules.nameExists', { name }));
    return;
  }

  extractingSubRule.value = true;
  try {
    const displayName = state.displayName.trim() || name;
    const description = state.description.trim();
    const draft: RuleSet = {
      ...cloneRuleset(state.payload.draft),
      config: {
        ...state.payload.draft.config,
        name,
        description,
      },
    };

    await subRuleApi.saveProject(auth.token, orgId.value, projectId.value, name, {
      name,
      display_name: displayName,
      description,
      draft,
      input_schema: [],
      output_schema: [],
      expected_seq: 0,
    });
    await refreshSubRuleAssets();

    if (projectStore.activeTabName !== state.parentTabName) {
      switchToTab(state.parentTabName);
    }

    const parentRuleset = inlineExtractedSubRule(
      retargetExtractedSubRuleStep(
        cloneRuleset(state.payload.parentRuleset),
        state.payload.subRuleStepId,
        name,
        displayName
      ),
      name,
      draft,
      state.payload.suggestedName
    );
    applyRulesetChange(parentRuleset, t('historyPanel.actionExtractSubRule', { name }));

    await projectStore.openSubRule(name, 'project');
    const tabName = `§${name}`;
    subRuleParentTabs.set(tabName, state.parentTabName);
    tabModes.set(tabName, 'flow');
    router.replace(`${projectBase.value}/editor/${encodeURIComponent(tabName)}`);

    MessagePlugin.success(t('subRules.extractSuccess', { name }));
    extractSubRuleState.value = null;
  } catch (e: any) {
    MessagePlugin.error(e.message || t('subRules.saveFailed'));
  } finally {
    extractingSubRule.value = false;
  }
}

function normalizeSubRuleReferences(parentRulesetName: string, ruleset: RuleSet) {
  let changed = false;
  const refsToCreate: string[] = [];

  const steps = ruleset.steps.map((step) => {
    if (step.type !== 'sub_rule') return step;

    const subRuleStep = step as SubRuleStep;
    const generatedName =
      subRuleStep.refName.trim() || `${sanitizeAssetName(parentRulesetName)}_${subRuleStep.id}`;
    const assetRef: NonNullable<SubRuleStep['assetRef']> = {
      ...(subRuleStep.assetRef ?? { scope: 'project' as const }),
      scope: subRuleStep.assetRef?.scope ?? ('project' as const),
      name: subRuleStep.assetRef?.name?.trim() || generatedName,
    };

    const needsPatch =
      !subRuleStep.refName.trim() ||
      !subRuleStep.assetRef ||
      !subRuleStep.assetRef.name?.trim() ||
      subRuleStep.assetRef.name !== assetRef.name;

    if (needsPatch) {
      changed = true;
      refsToCreate.push(generatedName);
      return {
        ...subRuleStep,
        refName: generatedName,
        assetRef,
      };
    }

    return subRuleStep;
  });

  return {
    ruleset: changed ? { ...ruleset, steps } : ruleset,
    refsToCreate,
  };
}

function sanitizeAssetName(name: string) {
  return (
    name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_]+/g, '_')
      .replace(/^_+|_+$/g, '') || 'sub_rule'
  );
}

function createDefaultSubRuleDraft(name: string): RuleSet {
  const terminal = Step.terminal({
    id: 'return_result',
    name: t('subRules.defaultTerminalName'),
    code: 'OK',
    message: {
      type: 'literal',
      value: '',
      valueType: 'string',
    },
    output: [],
    position: { x: 160, y: 120 },
  });

  return {
    config: {
      name,
      version: '0.1.0',
      description: t('subRules.defaultDescription'),
      enableTrace: true,
    },
    startStepId: terminal.id,
    steps: [terminal],
    groups: [],
    metadata: {
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  };
}

async function refreshSubRuleAssets() {
  if (!auth.token || !orgId.value || !projectId.value) return;
  subRuleAssetsLoading.value = true;
  try {
    subRuleAssets.value = await subRuleApi.listProject(
      auth.token,
      orgId.value,
      projectId.value,
      true
    );
    subRuleAssetsLoaded.value = true;
  } catch (e: any) {
    subRuleAssetsLoaded.value = false;
    MessagePlugin.warning(e.message || t('subRules.loadFailed'));
  } finally {
    subRuleAssetsLoading.value = false;
  }
}

function hasProjectSubRuleAsset(name: string) {
  return subRuleAssets.value.some((asset) => asset.scope === 'project' && asset.name === name);
}

async function ensureProjectSubRuleAsset(name: string) {
  if (!auth.token || !orgId.value || !projectId.value) return;
  const key = `${projectId.value}:${name}`;
  if (pendingSubRuleAssets.has(key)) return;

  if (!subRuleAssetsLoaded.value) {
    await refreshSubRuleAssets();
  }
  if (hasProjectSubRuleAsset(name)) return;

  pendingSubRuleAssets.add(key);
  try {
    await subRuleApi.saveProject(auth.token, orgId.value, projectId.value, name, {
      name,
      display_name: name,
      description: t('subRules.defaultDescription'),
      draft: createDefaultSubRuleDraft(name),
      input_schema: [],
      output_schema: [],
      expected_seq: 0,
    });
    await refreshSubRuleAssets();
  } catch (e: any) {
    MessagePlugin.warning(e.message || t('subRules.saveFailed'));
  } finally {
    pendingSubRuleAssets.delete(key);
  }
}

async function handleOpenSubRule(refName: string) {
  if (!refName) return;
  const parentTabName = projectStore.activeTab?.name ?? null;
  const scope =
    (projectStore.activeTab?.ruleset.steps as any[])?.find(
      (s: any) => s.type === 'sub_rule' && s.refName === refName
    )?.assetRef?.scope ?? 'project';
  if (scope === 'project') {
    await ensureProjectSubRuleAsset(refName);
  }
  try {
    await projectStore.openSubRule(refName, scope);
    const tabName = `§${refName}`;
    if (parentTabName && parentTabName !== tabName) {
      subRuleParentTabs.set(tabName, parentTabName);
    }
    tabModes.set(tabName, 'flow');
    router.replace(`${projectBase.value}/editor/${encodeURIComponent(tabName)}`);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('subRules.loadFailed'));
  }
}

function openCreateProjectSubRule() {
  newSubRuleName.value = makeUniqueProjectSubRuleName('sub_rule');
  newSubRuleDisplayName.value = '';
  newSubRuleDescription.value = '';
  showCreateSubRule.value = true;
}

async function openProjectSubRuleAsset(name: string) {
  if (!name) return;
  const parentTabName =
    projectStore.activeTab?.kind === 'sub_rule' ? null : projectStore.activeTab?.name ?? null;
  try {
    await projectStore.openSubRule(name, 'project');
    const tabName = `§${name}`;
    if (parentTabName && parentTabName !== tabName) {
      subRuleParentTabs.set(tabName, parentTabName);
    }
    tabModes.set(tabName, 'flow');
    router.replace(`${projectBase.value}/editor/${encodeURIComponent(tabName)}`);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('subRules.loadFailed'));
  }
}

async function handleCreateProjectSubRule() {
  if (!canEdit.value) {
    MessagePlugin.warning(t('editor.noPermission'));
    return;
  }

  if (!newSubRuleName.value.trim()) {
    MessagePlugin.warning(t('subRules.nameRequired'));
    return;
  }
  const name = sanitizeAssetName(newSubRuleName.value);

  if (!subRuleAssetsLoaded.value) {
    await refreshSubRuleAssets();
  }
  if (hasAnySubRuleAsset(name)) {
    MessagePlugin.warning(t('subRules.nameExists', { name }));
    return;
  }
  if (!auth.token || !orgId.value || !projectId.value) return;

  creatingSubRuleAsset.value = true;
  try {
    await subRuleApi.saveProject(auth.token, orgId.value, projectId.value, name, {
      name,
      display_name: newSubRuleDisplayName.value.trim() || name,
      description: newSubRuleDescription.value.trim() || t('subRules.defaultDescription'),
      draft: createDefaultSubRuleDraft(name),
      input_schema: [],
      output_schema: [],
      expected_seq: 0,
    });
    await refreshSubRuleAssets();
    showCreateSubRule.value = false;
    MessagePlugin.success(t('subRules.createSuccess'));
    await openProjectSubRuleAsset(name);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('subRules.saveFailed'));
  } finally {
    creatingSubRuleAsset.value = false;
  }
}

function returnToSubRuleParent() {
  const parentName = activeSubRuleParentName.value;
  if (!parentName) return;
  switchToTab(parentName);
  router.replace(`${projectBase.value}/editor/${encodeURIComponent(parentName)}`);
}

function handleVersionChange(event: Event) {
  const tab = projectStore.activeTab;
  if (!tab) return;

  const target = event.target as HTMLInputElement;
  const nextVersion = stripVersionSuffix(target.value);
  const nextRuleset: RuleSet = {
    ...tab.ruleset,
    config: {
      ...tab.ruleset.config,
      version: nextVersion,
    },
  };

  const action = buildHistoryAction(tab.ruleset, nextRuleset);
  updateRulesetState(tab.name, nextRuleset);
  scheduleEditHistoryEntry(tab.name, nextRuleset, action);
}

async function handleSave(name: string) {
  if (!canEdit.value) {
    MessagePlugin.warning(t('editor.noPermission'));
    return;
  }
  const tab = projectStore.openTabs.find((item) => item.name === name);
  if (!tab) return;

  const version = stripVersionSuffix(tab.ruleset.config.version);
  if (!version) {
    MessagePlugin.warning(t('editor.versionRequired'));
    return;
  }
  saving.value = true;
  try {
    flushPendingEditHistory(name);
    const result = await projectStore.saveRuleset(name);
    if (result?.conflict) {
      const tab = projectStore.openTabs.find((item) => item.name === name);
      if (!tab) {
        MessagePlugin.error(t('editor.saveFailed'));
        return;
      }
      conflictState.value = {
        rulesetName: name,
        localDraft: cloneRuleset(tab.ruleset),
        serverDraft: cloneRuleset(normalizeRuleset(result.server_draft, name)),
        serverSeq: result.server_seq,
      };
      return;
    }
    const tab = projectStore.openTabs.find((item) => item.name === name);
    if (tab) {
      markSaved(name, tab.ruleset);
      projectStore.setTabRuleset(name, cloneRuleset(tab.ruleset), false);
      if (tab.kind === 'sub_rule') {
        await refreshSubRuleAssets();
      }
      pushHistoryEntry(name, tab.ruleset, t('historyPanel.actionSaveCheckpoint'), 'save');
      await flushHistoryQueue(name);
    }
    const savedVersion = stripVersionSuffix(tab?.ruleset.config.version);
    MessagePlugin.success(
      savedVersion && savedVersion !== version
        ? t('editor.saveSuccessVersion', { version: savedVersion })
        : t('editor.saveSuccess')
    );
  } catch (e: any) {
    MessagePlugin.error(e.message || t('editor.saveFailed'));
  } finally {
    saving.value = false;
  }
}

async function resolveConflictUseServer() {
  const conflict = conflictState.value;
  if (!conflict) return;
  const tab = projectStore.openTabs.find((item) => item.name === conflict.rulesetName);
  if (!tab) {
    conflictState.value = null;
    return;
  }

  tab.draft_seq = conflict.serverSeq;
  markSaved(conflict.rulesetName, conflict.serverDraft);
  projectStore.setTabRuleset(conflict.rulesetName, cloneRuleset(conflict.serverDraft), false);
  syncDecisionTableFromRuleset(conflict.rulesetName, conflict.serverDraft);
  conflictState.value = null;
  MessagePlugin.success(t('conflict.useServerSuccess'));
}

async function resolveConflictUseLocal() {
  const conflict = conflictState.value;
  if (!conflict) return;
  const tab = projectStore.openTabs.find((item) => item.name === conflict.rulesetName);
  if (!tab) {
    conflictState.value = null;
    return;
  }

  tab.draft_seq = conflict.serverSeq;
  projectStore.setTabRuleset(conflict.rulesetName, cloneRuleset(conflict.localDraft), true);
  conflictState.value = null;
  await handleSave(conflict.rulesetName);
}

function openReleaseCenter() {
  if (!projectStore.activeTab) return;
  if (projectStore.activeTab.kind === 'sub_rule') return;
  router.push({
    name: 'project-release-request-create',
    params: {
      orgId: route.params.orgId,
      projectId: route.params.projectId,
    },
    query: { ruleset: projectStore.activeTab.name },
  });
}

function openDecisionContract() {
  const tab = projectStore.activeTab;
  if (!tab || tab.kind === 'sub_rule') return;
  router.push({
    name: 'contracts',
    params: {
      orgId: route.params.orgId,
      projectId: route.params.projectId,
    },
    query: { ruleset: tab.name },
  });
}

async function createMissingKnowledgeFacts() {
  const fields = activeKnowledgeAnalysis.value?.missingFields ?? [];
  if (!fields.length || !canEdit.value || creatingKnowledgeFacts.value) return;

  creatingKnowledgeFacts.value = true;
  try {
    for (const field of fields) {
      await catalogStore.upsertFact({
        name: field.name,
        data_type: field.dataType,
        source: `request.body.${field.name}`,
        null_policy: 'default',
        description: t('knowledgeAdvisor.generatedFactDescription'),
        owner: '',
      });
    }
    MessagePlugin.success(t('knowledgeAdvisor.createFactsSuccess', { count: fields.length }));
  } catch (error: any) {
    MessagePlugin.error(error?.message ?? t('facts.saveFailed'));
  } finally {
    creatingKnowledgeFacts.value = false;
  }
}

function handleCloseTab(name: string) {
  const tab = projectStore.openTabs.find((t) => t.name === name);
  if (tab?.dirty) {
    const dlg = DialogPlugin.confirm({
      header: t('editor.closeConfirm'),
      body: t('editor.closeConfirmBody', { name }),
      confirmBtn: { content: t('editor.closeConfirmBtn'), theme: 'danger' },
      cancelBtn: t('common.cancel'),
      onConfirm: async () => {
        projectStore.closeTab(name);
        await disposeTabHistory(name);
        dlg.hide();
        if (!projectStore.activeTabName) {
          router.replace(`${projectBase.value}/editor`);
        }
      },
    });
  } else {
    projectStore.closeTab(name);
    void disposeTabHistory(name);
    if (!projectStore.activeTabName) {
      router.replace(`${projectBase.value}/editor`);
    }
  }
}

async function handleCreateRuleset() {
  if (!newName.value.trim()) {
    MessagePlugin.warning(t('editor.nameRequired'));
    return;
  }
  creating.value = true;
  try {
    let rs: RuleSet;
    const name = newName.value.trim();

    if (newType.value === 'table') {
      const doc = createEmptyTableDocument(name);
      rs = documentToRuleSet(doc);
      rs.config = {
        ...rs.config,
        metadata: { ...(rs.config.metadata ?? {}), _table: JSON.stringify(doc.table) },
      };
    } else {
      // Flow: Decision → Terminal
      const decisionId = generateId();
      const terminalId = generateId();
      rs = {
        config: { name, version: '1.0.0' },
        startStepId: decisionId,
        steps: [
          Step.decision({
            id: decisionId,
            name: 'start',
            branches: [],
            defaultNextStepId: terminalId,
          }),
          Step.terminal({
            id: terminalId,
            name: 'result',
            code: 'DEFAULT',
          }),
        ],
      };
    }

    await projectStore.createRuleset(rs);
    showCreate.value = false;
    newName.value = '';
    MessagePlugin.success(t('editor.createSuccess'));
    await openRuleset(name, newType.value === 'table' ? 'table' : 'flow');
    pushHistoryEntry(name, rs, t('historyPanel.actionCreateRuleset'), 'create');
    showHistoryPanel.value = true;
  } catch (e: any) {
    MessagePlugin.error(e.message || t('editor.createFailed'));
  } finally {
    creating.value = false;
  }
}

function handleDeleteRuleset(name: string) {
  const dlg = DialogPlugin.confirm({
    header: t('editor.deleteDialog'),
    body: t('editor.deleteConfirm', { name }),
    confirmBtn: { content: t('editor.deleteConfirmBtn'), theme: 'danger' },
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      try {
        await projectStore.deleteRuleset(name);
        await disposeTabHistory(name);
        dlg.hide();
        MessagePlugin.success(t('editor.deleteSuccess'));
        if (!projectStore.activeTabName && projectStore.rulesets.length > 0) {
          await openRuleset(projectStore.rulesets[0].name);
        }
      } catch (e: any) {
        MessagePlugin.error(e.message);
      }
    },
  });
}

function setEditorMode(mode: 'form' | 'flow' | 'table') {
  const tab = projectStore.activeTab;
  if (!tab) return;
  if (mode === 'table' && !canBeTable(tab.ruleset)) {
    MessagePlugin.warning(t('editor.tableUnsupported'));
    return;
  }
  editorMode.value = mode;
  tabModes.set(tab.name, mode);
}

onUnmounted(() => {
  for (const name of Array.from(editHistoryTimers.keys())) {
    flushPendingEditHistory(name);
  }
  for (const name of Array.from(historyFlushTimers.keys())) {
    void flushHistoryQueue(name);
  }
});
</script>

<template>
  <div class="editor-shell">
    <!-- ── Left sidebar: ruleset list ── -->
    <aside v-show="showRuleList" class="ruleset-sidebar">
      <div class="ruleset-sidebar__header">
        <input
          v-model="ruleFilter"
          type="search"
          :placeholder="t('workbench.filterRules')"
          :aria-label="t('workbench.filterRules')"
        />
      </div>

      <div class="ruleset-sidebar__list">
        <section class="sidebar-section">
          <div class="sidebar-section__header">
            <span>{{ t('editor.rulesets') }}</span>
            <button
              v-if="canEdit"
              class="sidebar-btn"
              :title="t('editor.newRuleset')"
              @click="showCreate = true"
            >
              <t-icon name="add" size="14px" />
            </button>
          </div>
          <div v-if="projectStore.loading" class="sidebar-empty sidebar-empty--compact">
            <t-loading size="small" />
          </div>
          <div v-else-if="projectStore.rulesets.length === 0" class="sidebar-empty">
            {{ t('editor.noRulesets') }}
          </div>
          <div
            v-for="rs in visibleRulesets"
            :key="rs.name"
            class="ruleset-item"
            :class="{ 'is-active': rs.name === projectStore.activeTabName }"
            role="button"
            tabindex="0"
            @keydown.enter="openRuleset(rs.name)"
            @click="
              openRuleset(rs.name);
              closeRuleListOnNarrow();
            "
          >
            <t-icon name="file-code" size="14px" class="ruleset-item__icon" />
            <span class="ruleset-item__name">{{ rs.name }}</span>
            <span
              v-if="projectStore.openTabs.find((t) => t.name === rs.name)?.dirty"
              class="ruleset-item__dot"
              :title="t('editor.unsaved')"
            />
          </div>
        </section>

        <section class="sidebar-section sidebar-section--sub-rules">
          <div class="sidebar-section__header">
            <span>{{ t('subRules.projectAssets') }}</span>
            <button
              v-if="canEdit"
              class="sidebar-btn"
              :title="t('subRules.createTitle')"
              @click="openCreateProjectSubRule"
            >
              <t-icon name="add" size="14px" />
            </button>
          </div>
          <div v-if="subRuleAssetsLoading" class="sidebar-empty sidebar-empty--compact">
            <t-loading size="small" />
          </div>
          <div v-else-if="projectSubRuleAssets.length === 0" class="sidebar-empty">
            {{ t('subRules.noProjectAssets') }}
          </div>
          <div
            v-for="asset in projectSubRuleAssets"
            :key="asset.id"
            class="ruleset-item ruleset-item--sub-rule"
            :class="{ 'is-active': `§${asset.name}` === projectStore.activeTabName }"
            @click="openProjectSubRuleAsset(asset.name)"
          >
            <t-icon name="git-branch" size="14px" class="ruleset-item__icon" />
            <span class="ruleset-item__name">
              {{ asset.display_name || asset.name }}
              <small v-if="asset.display_name" class="ruleset-item__alias">{{ asset.name }}</small>
            </span>
            <span
              v-if="projectStore.openTabs.find((t) => t.name === `§${asset.name}`)?.dirty"
              class="ruleset-item__dot"
              :title="t('editor.unsaved')"
            />
          </div>
        </section>
      </div>
    </aside>

    <div v-show="showRuleList" class="ruleset-backdrop" @click="showRuleList = false" />

    <!-- ── Main area ── -->
    <div class="editor-main">
      <header v-if="projectStore.activeTab" class="bench">
        <button
          class="bench__icon"
          :aria-pressed="showRuleList"
          :aria-label="t('workbench.toggleList')"
          :title="t('workbench.toggleList')"
          @click="showRuleList = !showRuleList"
        >
          <t-icon name="view-list" size="15px" />
        </button>
        <h1 class="bench__name" :title="projectStore.activeTab.name">
          {{ activeSubRuleName ?? projectStore.activeTab.name }}
        </h1>
        <div class="bench__version">
          <label>
            <span>{{ t('workbench.draft') }}</span>
            <input
              :value="activeDraftVersion"
              :disabled="!canEdit"
              placeholder="1.0.0"
              class="toolbar-version__input"
              :aria-label="t('common.version')"
              :title="
                requiresVersionBump
                  ? t('editor.versionBumpOnSave', { version: activePublishedVersion })
                  : undefined
              "
              @input="handleVersionChange"
            />
          </label>
          <i18n-t
            v-if="activePublishedVersion"
            keypath="workbench.online"
            tag="span"
            scope="global"
            class="bench__online"
          >
            <template #version
              ><code>{{ activePublishedVersion }}</code></template
            >
          </i18n-t>
          <span class="bench__state" :class="`is-${saveState}`" role="status">
            {{ t(`workbench.state.${saveState}`) }}
          </span>
        </div>

        <div class="bench__modes" role="group" :aria-label="t('menuBar.view')">
          <button
            v-for="mode in MODES"
            :key="mode"
            class="mode-btn"
            :aria-pressed="editorMode === mode"
            @click="setEditorMode(mode)"
          >
            {{ t(`workbench.mode.${mode}`) }}
          </button>
        </div>

        <div class="bench__actions">
          <button
            class="bench__icon"
            :disabled="!canUndoHistory"
            :aria-label="t('menuBar.undo')"
            :title="t('menuBar.undo')"
            @click="undoHistory"
          >
            <t-icon name="rollback" size="15px" />
          </button>
          <button
            class="bench__icon"
            :disabled="!canRedoHistory"
            :aria-label="t('menuBar.redo')"
            :title="t('menuBar.redo')"
            @click="redoHistory"
          >
            <t-icon name="rollfront" size="15px" />
          </button>
          <div
            v-if="knowledgeAdvisorVisible"
            class="knowledge-dock"
            :class="{
              'has-missing': (activeKnowledgeAnalysis?.missingFields.length ?? 0) > 0,
              'has-contract': activeKnowledgeAnalysis?.hasContract,
              'is-open': showKnowledgeAdvisorPanel,
            }"
          >
            <button
              type="button"
              class="knowledge-dock__trigger"
              :aria-expanded="showKnowledgeAdvisorPanel"
              :aria-label="t('knowledgeAdvisor.title')"
              @click.stop="toggleKnowledgeAdvisorPanel"
            >
              <span class="knowledge-dock__mark">
                <t-icon name="layers" size="13px" />
              </span>
              <span class="knowledge-dock__label">{{ t('workbench.fields') }}</span>
              <span
                v-if="activeKnowledgeAnalysis?.missingFields.length"
                class="knowledge-dock__stat"
                >{{ activeKnowledgeAnalysis.missingFields.length }}</span
              >
              <t-icon class="knowledge-dock__chevron" name="chevron-down" size="12px" />
            </button>
            <div
              v-if="showKnowledgeAdvisorPanel"
              class="knowledge-dock__panel"
              role="dialog"
              :aria-label="t('knowledgeAdvisor.title')"
              @click.stop
            >
              <div class="knowledge-dock__panel-head">
                <span class="knowledge-dock__panel-mark">
                  <t-icon name="layers" size="16px" />
                </span>
                <span class="knowledge-dock__panel-copy">
                  <strong>{{ knowledgeAdvisorSummary }}</strong>
                  <small>{{ knowledgeAdvisorDetail }}</small>
                </span>
              </div>
              <div class="knowledge-dock__panel-stats">
                <span>
                  {{
                    t('knowledgeAdvisor.fieldsStat', {
                      count: activeKnowledgeAnalysis?.referencedFields.length ?? 0,
                    })
                  }}
                </span>
                <span>
                  {{
                    t('knowledgeAdvisor.assetsStat', {
                      facts: catalogStore.facts.length,
                      concepts: catalogStore.concepts.length,
                    })
                  }}
                </span>
                <span :class="{ 'is-warn': !activeKnowledgeAnalysis?.hasContract }">
                  {{
                    activeKnowledgeAnalysis?.hasContract
                      ? t('knowledgeAdvisor.contractReady')
                      : t('knowledgeAdvisor.contractMissing')
                  }}
                </span>
              </div>
              <div class="knowledge-dock__panel-actions">
                <button
                  v-if="(activeKnowledgeAnalysis?.missingFields.length ?? 0) > 0 && canEdit"
                  type="button"
                  class="knowledge-dock__btn knowledge-dock__btn--primary"
                  :disabled="creatingKnowledgeFacts"
                  @click="createMissingKnowledgeFacts"
                >
                  <t-icon name="add" size="13px" />
                  {{
                    t('knowledgeAdvisor.createMissingFacts', {
                      count: activeKnowledgeAnalysis?.missingFields.length ?? 0,
                    })
                  }}
                </button>
                <button type="button" class="knowledge-dock__btn" @click="openDecisionContract">
                  <t-icon name="file-code" size="13px" />
                  {{
                    activeKnowledgeAnalysis?.hasContract
                      ? t('knowledgeAdvisor.openContract')
                      : t('knowledgeAdvisor.defineContract')
                  }}
                </button>
              </div>
            </div>
          </div>

          <t-dropdown
            trigger="click"
            placement="bottom-right"
            :max-column-width="360"
            :options="moreOptions"
            @click="(o: any) => onMore(o.value)"
          >
            <button
              class="bench__icon"
              :aria-label="t('workbench.more')"
              :title="t('workbench.more')"
            >
              <t-icon name="ellipsis" size="16px" />
            </button>
          </t-dropdown>
          <button class="bench__btn" :aria-pressed="showTests" @click="toggleTests">
            {{ t('workbench.tests') }}
          </button>
          <button class="bench__btn" :aria-pressed="showExecution" @click="toggleExecution">
            {{ t('workbench.run') }}
          </button>
          <button
            v-if="canEdit"
            class="bench__btn toolbar-btn--save"
            :class="{ 'is-due': saveState !== 'saved' }"
            :disabled="saving"
            @click="handleSave(projectStore.activeTab.name)"
          >
            {{ t('common.save') }}
          </button>
          <button
            v-if="canPublish && projectStore.activeTab.kind !== 'sub_rule'"
            class="bench__btn is-primary"
            @click="openReleaseCenter"
          >
            {{ t('workbench.release') }}
          </button>
        </div>
      </header>

      <!-- One open rule needs no tab strip. -->
      <div v-if="projectStore.openTabs.length > 1" class="editor-tabs">
        <div
          v-for="tab in projectStore.openTabs"
          :key="tab.name"
          class="editor-tab"
          :class="{ 'is-active': tab.name === projectStore.activeTabName }"
          @click="switchToTab(tab.name)"
        >
          <span class="tab-name">{{
            tab.name.startsWith('§') ? tab.name.slice(1) : tab.name
          }}</span>
          <span v-if="tab.dirty" class="tab-dot" :title="t('editor.unsaved')" />
          <button
            class="tab-close"
            :aria-label="t('editor.close')"
            @click.stop="handleCloseTab(tab.name)"
          >
            <t-icon name="close" size="12px" />
          </button>
        </div>
      </div>

      <!-- Empty state (no tab open) -->
      <div v-if="!projectStore.activeTab" class="editor-empty">
        <div class="editor-empty__inner">
          <t-icon name="file-code" size="48px" class="editor-empty__icon" />
          <p class="editor-empty__title">{{ t('editor.emptyHint') }}</p>
          <t-button v-if="canEdit" variant="outline" @click="showCreate = true">
            <t-icon name="add" />
            {{ t('editor.newRulesetBtn') }}
          </t-button>
        </div>
      </div>

      <!-- Editor area with the run panel beside it -->
      <div v-else class="editor-body">
        <div class="editor-stage">
          <div class="editor-canvas">
            <template v-if="projectStore.activeTab">
              <div class="editor-view-shell">
                <div v-if="activeSubRuleName" class="sub-rule-focus-strip">
                  <div class="sub-rule-focus-strip__main">
                    <t-icon name="git-branch" size="15px" />
                    <span class="sub-rule-focus-strip__title">
                      {{ t('subRules.focusTitle', { name: activeSubRuleName }) }}
                    </span>
                    <span class="sub-rule-focus-strip__desc">{{ t('subRules.focusDesc') }}</span>
                  </div>
                  <button
                    v-if="activeSubRuleParentName"
                    class="sub-rule-focus-strip__back"
                    @click="returnToSubRuleParent"
                  >
                    <t-icon name="rollback" size="14px" />
                    {{ t('subRules.returnParent') }}
                  </button>
                </div>
                <!-- Form mode -->
                <RuleOutline
                  v-if="editorMode === 'form'"
                  :model-value="projectStore.activeTab.ruleset"
                  :disabled="!canEdit"
                  :managed-sub-rules="subRuleAssetOptions"
                  :suggestions="catalogFieldSuggestions"
                  :path="showExecution ? executionTrace?.path : undefined"
                  @update:model-value="handleRulesetChange"
                  @open-sub-rule="handleOpenSubRule"
                />
                <!-- Flow mode -->
                <OrdoFlowEditor
                  v-else-if="editorMode === 'flow'"
                  :model-value="projectStore.activeTab.ruleset"
                  :disabled="!canEdit"
                  :managed-sub-rules="subRuleAssetOptions"
                  :suggestions="catalogFieldSuggestions"
                  :execution-trace="executionTrace"
                  :execution-ruleset="activeExecutableRuleset"
                  :trace-mode="flowTraceMode"
                  @update:model-value="handleRulesetChange"
                  @open-sub-rule="handleOpenSubRule"
                  @extract-sub-rule="handleExtractSubRule"
                  @extract-sub-rule-invalid="handleExtractSubRuleInvalid"
                />
                <!-- Decision table mode -->
                <OrdoDecisionTable
                  v-else-if="editorMode === 'table' && activeDecisionTable"
                  :model-value="activeDecisionTable"
                  :schema="catalogStore.schemaFields"
                  :disabled="!canEdit"
                  @update:model-value="handleTableChange"
                  @show-as-flow="handleShowAsFlow"
                />
              </div>
            </template>
          </div>

          <RunDock
            v-if="showExecution && projectStore.activeTab"
            :name="projectStore.activeTab.name"
            :ruleset="activeExecutableRuleset"
            :published="publishedRuleset"
            :published-version="activePublishedVersion"
            :fields="activeKnowledgeAnalysis?.referencedFields ?? []"
            :busy="subRuleHydrationLoading"
            :problem="conceptExecutionError || subRuleHydrationError"
            :can-save-case="canEdit && projectStore.activeTab.kind !== 'sub_rule'"
            @close="showExecution = false"
            @trace="handleRunTrace"
            @show-flow="setEditorMode('flow')"
            @save-case="saveRunAsCase"
          />
        </div>

        <!-- Test case panel -->
        <TestCasePanel
          v-if="showTests"
          :project-id="projectId"
          :ruleset-name="projectStore.activeTab?.name ?? ''"
          :ruleset="activeExecutableRuleset"
          :sub-rule-mode="projectStore.activeTab?.kind === 'sub_rule'"
          :visible="showTests"
          :height="testsHeight"
          @update:visible="showTests = $event"
          @update:height="testsHeight = $event"
          @show-in-flow="handleShowInFlow"
          @open-sub-rule-trace="handleOpenSubRuleTrace"
        />
      </div>

      <div
        v-if="projectStore.activeTab && showHistoryPanel"
        class="history-panel-wrap"
        :style="{
          bottom: (showTests ? testsHeight : 0) + 20 + 'px',
        }"
      >
        <ChangeHistoryPanel
          :entries="activeHistoryEntries"
          :current-index="activeHistoryIndex"
          :collapsed="historyPanelCollapsed"
          :loading="activeHistoryState?.loading"
          :syncing="activeHistoryState?.syncing"
          :can-undo="canUndoHistory"
          :can-redo="canRedoHistory"
          @toggle="historyPanelCollapsed = !historyPanelCollapsed"
          @undo="undoHistory"
          @redo="redoHistory"
          @restore="restoreHistory"
        />
      </div>
    </div>

    <AiSidebar
      v-if="showAiPanel"
      :org-id="orgId"
      :project-id="projectId"
      @close="showAiPanel = false"
    />

    <!-- Create ruleset dialog -->
    <t-dialog
      v-model:visible="showCreate"
      :header="t('editor.createDialog')"
      :confirm-btn="{ content: t('common.create'), loading: creating }"
      @confirm="handleCreateRuleset"
      @close="showCreate = false"
      width="440px"
    >
      <t-form label-align="top">
        <t-form-item :label="t('editor.nameLabel')" required>
          <t-input
            v-model="newName"
            :placeholder="t('editor.namePlaceholder')"
            autofocus
            @keyup.enter="handleCreateRuleset"
          />
        </t-form-item>
        <t-form-item :label="t('editor.typeLabel')">
          <t-radio-group v-model="newType" variant="default-filled">
            <t-radio-button value="flow">
              <t-icon name="tree-round-dot-vertical" size="14px" />
              {{ t('editor.flowType') }}
            </t-radio-button>
            <t-radio-button value="table">
              <t-icon name="table" size="14px" />
              {{ t('editor.tableType') }}
            </t-radio-button>
          </t-radio-group>
        </t-form-item>
      </t-form>
    </t-dialog>

    <t-dialog
      v-model:visible="showCreateSubRule"
      :header="t('subRules.createTitle')"
      :confirm-btn="{ content: t('common.create'), loading: creatingSubRuleAsset }"
      @confirm="handleCreateProjectSubRule"
      @close="showCreateSubRule = false"
      width="460px"
    >
      <t-form label-align="top">
        <p class="create-sub-rule-dialog__desc">{{ t('subRules.createDesc') }}</p>
        <t-form-item :label="t('subRules.name')" required>
          <t-input
            v-model="newSubRuleName"
            :placeholder="t('subRules.namePlaceholder')"
            autofocus
            @keyup.enter="handleCreateProjectSubRule"
          />
        </t-form-item>
        <t-form-item :label="t('subRules.displayName')">
          <t-input
            v-model="newSubRuleDisplayName"
            :placeholder="t('subRules.displayNamePlaceholder')"
          />
        </t-form-item>
        <t-form-item :label="t('subRules.description')">
          <t-textarea
            v-model="newSubRuleDescription"
            :placeholder="t('subRules.descriptionPlaceholder')"
            :autosize="{ minRows: 2, maxRows: 4 }"
          />
        </t-form-item>
      </t-form>
    </t-dialog>

    <t-dialog
      :visible="!!extractSubRuleState"
      :header="t('subRules.extractTitle')"
      :confirm-btn="{ content: t('subRules.extractConfirm'), loading: extractingSubRule }"
      width="480px"
      @confirm="confirmExtractSubRule"
      @close="extractSubRuleState = null"
    >
      <t-form v-if="extractSubRuleState" label-align="top">
        <p class="extract-sub-rule-dialog__desc">
          {{
            t('subRules.extractDesc', {
              count: extractSubRuleState.payload.selectedStepCount,
            })
          }}
        </p>
        <t-form-item :label="t('subRules.name')" required>
          <t-input
            v-model="extractSubRuleState.name"
            :placeholder="t('subRules.namePlaceholder')"
          />
        </t-form-item>
        <t-form-item :label="t('subRules.displayName')">
          <t-input
            v-model="extractSubRuleState.displayName"
            :placeholder="t('subRules.displayNamePlaceholder')"
          />
        </t-form-item>
        <t-form-item :label="t('subRules.description')">
          <t-textarea v-model="extractSubRuleState.description" :autosize="{ minRows: 3 }" />
        </t-form-item>
      </t-form>
    </t-dialog>

    <DraftConflictDialog
      v-if="conflictState"
      :local-draft="conflictState.localDraft"
      :server-draft="conflictState.serverDraft"
      @use-local="resolveConflictUseLocal"
      @use-server="resolveConflictUseServer"
    />
  </div>
</template>

<style scoped>
/* ── Layout ── */
.editor-shell {
  display: flex;
  height: 100%;
  overflow: hidden;
  background: var(--ordo-bg-app);
}

/* ── Left sidebar ── */
.ruleset-sidebar {
  width: 200px;
  flex-shrink: 0;
  background: var(--ordo-bg-app);
  border-right: 1px solid var(--ordo-border-color);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.ruleset-backdrop {
  display: none;
}

.sidebar-btn {
  width: 24px;
  height: 24px;
  border: none;
  background: transparent;
  cursor: pointer;
  color: var(--ordo-text-secondary);
  border-radius: 4px;
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}

.sidebar-btn:hover {
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-primary);
}

.ruleset-sidebar__list {
  flex: 1;
  overflow-y: auto;
  padding: 6px 0 10px;
}

.sidebar-section {
  padding: 0 0 8px;
}

.sidebar-section + .sidebar-section {
  border-top: 1px solid var(--ordo-border-light);
  padding-top: 8px;
}

.sidebar-section__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  min-height: 28px;
  padding: 0 8px 0 12px;
  color: var(--ordo-text-tertiary);
  font-size: 12px;
  font-weight: 600;
}

.sidebar-empty {
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 14px 12px;
  font-size: 12px;
  color: var(--ordo-text-tertiary);
  text-align: center;
}

.sidebar-empty--compact {
  padding: 10px 12px;
}

.ruleset-item {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 4px 12px;
  cursor: pointer;
  font-size: 13px;
  color: var(--ordo-text-primary);
  position: relative;
  user-select: none;
}

.ruleset-item:hover {
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-primary);
}

.ruleset-item.is-active {
  background: var(--ordo-bg-pressed);
  font-weight: 600;
  box-shadow: inset 2px 0 0 var(--ordo-accent);
}

.ruleset-item__icon {
  flex-shrink: 0;
  opacity: 0.6;
}

.ruleset-item__name {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  font-family: var(--ordo-font-mono);
}

.ruleset-item__alias {
  display: block;
  margin-top: 1px;
  overflow: hidden;
  text-overflow: ellipsis;
  color: var(--ordo-text-tertiary);
  font-size: 11px;
  font-family: var(--ordo-font-mono);
}

.ruleset-item__dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--ordo-accent);
  flex-shrink: 0;
}

.editor-main {
  flex: 1;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  min-width: 0;
  position: relative;
}

.tab-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--ordo-accent);
  flex-shrink: 0;
}

.editor-body {
  flex: 1;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.editor-canvas {
  flex: 1;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

.editor-view-shell {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.editor-view-shell > :not(.sub-rule-focus-strip):not(.sub-rule-advisor) {
  flex: 1;
  min-height: 0;
}

.knowledge-dock {
  position: relative;
  flex: 0 0 auto;
}

.knowledge-dock__panel {
  position: absolute;
  top: calc(100% + 8px);
  right: 0;
  width: 360px;
  padding: 12px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-panel);
  box-shadow: var(--ordo-shadow-lg);
  z-index: 90;
}

.knowledge-dock__panel-head {
  display: flex;
  align-items: flex-start;
  gap: 10px;
}

.knowledge-dock__panel-mark {
  width: 30px;
  height: 30px;
  border-radius: var(--ordo-radius-md);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  color: var(--ordo-success);
  background: var(--ordo-success-bg);
  flex: 0 0 auto;
}

.knowledge-dock.has-missing .knowledge-dock__panel-mark {
  color: var(--ordo-warning);
  background: var(--ordo-warning-bg);
}

.knowledge-dock__panel-copy {
  min-width: 0;
  display: grid;
  gap: 3px;
}

.knowledge-dock__panel-copy strong {
  color: var(--ordo-text-primary);
  font-size: 13px;
}

.knowledge-dock__panel-copy small {
  color: var(--ordo-text-tertiary);
  font-size: 12px;
  line-height: 1.45;
}

.knowledge-dock__panel-stats {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 12px;
}

.knowledge-dock__panel-stats span {
  height: 24px;
  border: 1px solid var(--ordo-border-light);
  border-radius: 999px;
  display: inline-flex;
  align-items: center;
  padding: 0 8px;
  color: var(--ordo-text-secondary);
  background: var(--ordo-bg-item);
  font-size: 11px;
  font-weight: 700;
}

.knowledge-dock__panel-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 12px;
}

.knowledge-dock__btn {
  height: 28px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 0 10px;
  color: var(--ordo-text-secondary);
  background: var(--ordo-bg-item);
  cursor: pointer;
  font-size: 12px;
  font-weight: 500;
}

.knowledge-dock__btn:hover {
  border-color: var(--ordo-control-border);
  color: var(--ordo-text-primary);
  background: var(--ordo-bg-item-hover);
}

.knowledge-dock__btn:disabled {
  cursor: wait;
  opacity: 0.58;
}

.knowledge-dock__btn--primary {
  border-color: var(--ordo-accent);
  color: var(--ordo-text-inverse);
  background: var(--ordo-accent);
}

.knowledge-dock__btn--primary:hover {
  color: var(--ordo-text-inverse);
  background: var(--ordo-accent-hover);
}

.sub-rule-focus-strip {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-toolbar);
}

.sub-rule-focus-strip__main {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.sub-rule-focus-strip__title {
  color: var(--ordo-text-primary);
  font-size: 13px;
  font-weight: 700;
}

.sub-rule-focus-strip__desc {
  color: var(--ordo-text-tertiary);
  font-size: 12px;
}

.sub-rule-focus-strip__back {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: 1px solid var(--ordo-border-color);
  border-radius: 999px;
  background: var(--ordo-bg-item);
  color: var(--ordo-text-secondary);
  padding: 5px 10px;
  font-size: 12px;
  cursor: pointer;
}

.sub-rule-focus-strip__back:hover {
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-primary);
}

.extract-sub-rule-dialog__desc {
  margin: 0 0 16px;
  color: var(--ordo-text-secondary);
  font-size: 13px;
  line-height: 1.6;
}

.create-sub-rule-dialog__desc {
  margin: 0 0 16px;
  color: var(--ordo-text-secondary);
  font-size: 13px;
  line-height: 1.6;
}

.history-panel-wrap {
  position: absolute;
  right: 20px;
  z-index: 15;
  transition: bottom 0.18s ease;
}

/* ── Empty ── */
.editor-empty {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
}

.editor-empty__inner {
  text-align: center;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 16px;
}

.editor-empty__icon {
  color: var(--ordo-text-tertiary);
}

.editor-empty__title {
  font-size: 14px;
  color: var(--ordo-text-secondary);
  margin: 0;
}

/* ── Workbench bar ── */
.bench {
  min-height: 40px;
  flex-shrink: 0;
  padding: 4px 12px;
  display: flex;
  align-items: center;
  gap: 10px;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-panel);
  font-size: 13px;
}

.bench button {
  font-family: inherit;
  cursor: pointer;
}

.bench :is(button, input):focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: 1px;
}

.bench__name {
  margin: 0;
  min-width: 0;
  max-width: 260px;
  font-family: var(--ordo-font-mono);
  font-size: 14px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bench__version {
  display: flex;
  align-items: center;
  gap: 10px;
  color: var(--ordo-text-secondary);
  white-space: nowrap;
}

.bench__version label {
  display: flex;
  align-items: center;
  gap: 5px;
}

.toolbar-version__input {
  width: 58px;
  height: 26px;
  padding: 0 6px;
  border: 1px solid transparent;
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-gray-100);
  color: var(--ordo-text-primary);
  font: 13px var(--ordo-font-mono);
}

.toolbar-version__input:hover {
  border-color: var(--ordo-border-color);
}

.bench__online code {
  font-family: var(--ordo-font-mono);
}

.bench__state.is-dirty {
  color: var(--ordo-warning);
  font-weight: 600;
}

.bench__state.is-layout {
  color: var(--ordo-accent);
}

.bench__modes {
  margin: 0 auto;
  display: flex;
  padding: 2px;
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-tertiary);
}

.mode-btn {
  height: 26px;
  padding: 0 12px;
  border: 0;
  border-radius: 3px;
  background: none;
  color: var(--ordo-text-secondary);
  font-size: 13px;
  white-space: nowrap;
}

.mode-btn[aria-pressed='true'] {
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
  font-weight: 600;
  box-shadow: var(--ordo-shadow-sm);
}

.bench__actions {
  display: flex;
  align-items: center;
  gap: 4px;
}

.bench__icon,
.knowledge-dock__trigger {
  height: 30px;
  min-width: 30px;
  padding: 0 7px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  border: 0;
  border-radius: var(--ordo-radius-md);
  background: none;
  color: var(--ordo-text-secondary);
  font-size: 13px;
  white-space: nowrap;
}

.bench__btn {
  height: 30px;
  padding: 0 11px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
  font-size: 13px;
  font-weight: 500;
  white-space: nowrap;
}

:is(.bench__icon, .bench__btn, .knowledge-dock__trigger):hover {
  background: var(--ordo-hover-bg);
}

:is(.bench__icon, .bench__btn)[aria-pressed='true'] {
  color: var(--ordo-text-primary);
  background: var(--ordo-bg-pressed);
}

.bench__icon:disabled,
.bench__btn:disabled {
  opacity: 0.4;
  cursor: default;
}

.bench__btn.is-due {
  border-color: var(--ordo-accent);
  color: var(--ordo-accent);
}

.bench__btn.is-primary {
  border-color: var(--ordo-accent);
  background: var(--ordo-accent);
  color: var(--ordo-text-inverse);
}

.bench__btn.is-primary:hover {
  background: var(--ordo-accent-hover);
}

.knowledge-dock__mark,
.knowledge-dock__chevron {
  display: none;
}

.knowledge-dock__stat {
  min-width: 16px;
  padding: 0 4px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-gray-200);
  font-size: 11px;
  line-height: 16px;
  text-align: center;
}

/* ── Tabs: only with several rules open ── */
.editor-tabs {
  height: 32px;
  flex-shrink: 0;
  display: flex;
  overflow-x: auto;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-gray-100);
}

.editor-tab {
  padding: 0 6px 0 12px;
  display: flex;
  align-items: center;
  gap: 6px;
  border-right: 1px solid var(--ordo-border-color);
  color: var(--ordo-text-secondary);
  font: 12px var(--ordo-font-mono);
  white-space: nowrap;
  cursor: pointer;
}

.editor-tab.is-active {
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
}

.tab-close {
  width: 20px;
  height: 20px;
  padding: 0;
  border: 0;
  border-radius: 3px;
  background: none;
  color: var(--ordo-text-tertiary);
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  cursor: pointer;
  opacity: 0;
}

.tab-close:hover {
  background: var(--ordo-hover-bg);
  color: var(--ordo-text-primary);
}

:is(.editor-tab:hover, .editor-tab.is-active) .tab-close,
.tab-close:focus-visible {
  opacity: 1;
}

.ruleset-sidebar__header {
  padding: 7px 8px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.ruleset-sidebar__header input {
  width: 100%;
  height: 29px;
  padding: 0 8px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-input);
  color: var(--ordo-text-primary);
  font: 13px var(--ordo-font-sans);
}

.ruleset-sidebar__header input:focus-visible,
.ruleset-item:focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.editor-stage {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
}

.editor-stage > .editor-canvas {
  min-width: 0;
}

/* The canvas toolbar shares the workbench's control size and scrolls instead of wrapping. */
.editor-canvas :deep(.flow-toolbar) {
  min-height: 40px;
  padding: 5px 12px;
  gap: 8px;
  overflow-x: auto;
  scrollbar-width: none;
  white-space: nowrap;
  background: var(--ordo-bg-toolbar);
}

.editor-canvas :deep(.flow-toolbar .toolbar-group) {
  flex-shrink: 0;
}

.editor-canvas :deep(.flow-toolbar :is(.toolbar-btn, .toolbar-select)) {
  height: 28px;
  padding-block: 0;
  border-color: transparent;
  background: none;
}

.editor-canvas :deep(.flow-toolbar .toolbar-btn:not(:disabled):hover) {
  background: var(--ordo-hover-bg);
}

.editor-canvas :deep(.flow-toolbar .toolbar-btn.active) {
  background: var(--ordo-bg-pressed);
  color: var(--ordo-text-primary);
}

.editor-canvas :deep(.flow-toolbar .toolbar-label) {
  display: none;
}

/* Steps off the path are grey instead of see-through, so their text stays readable. */
.editor-canvas :deep(.vue-flow__node:is(.execution-dimmed, .path-dimmed)) {
  opacity: 1;
  filter: grayscale(1);
}

.editor-canvas :deep(:is(.execution-dimmed, .path-dimmed) .flow-node) {
  border-color: var(--ordo-gray-300) !important;
}

.editor-canvas :deep(.path-dimmed :is(.edge-label-bg, .edge-label-text)) {
  opacity: 1;
}

.editor-canvas :deep(.group-header :is(.group-label, .step-badge)) {
  background: none;
  color: var(--ordo-text-primary);
}

.editor-canvas :deep(.branch-label:not(.default-label)) {
  font-family: var(--ordo-font-mono);
}

/* In a narrow panel the field gets its own line, or its button hides the value. */
.editor-canvas :deep(.ordo-condition-builder) {
  container-type: inline-size;
}

@container (max-width: 420px) {
  .editor-canvas :deep(.ordo-condition-builder__row) {
    grid-template-columns: 72px minmax(0, 1fr);
  }

  .editor-canvas :deep(.ordo-condition-builder__operator) {
    width: 100%;
    padding: 0 4px;
  }

  .editor-canvas :deep(.ordo-condition-builder__input-left) {
    grid-column: 1 / -1;
  }
}

.editor-canvas :deep(:is(.start-badge, .node-badge.start)) {
  color: var(--ordo-text-inverse);
}

.editor-canvas :deep(.vue-flow__minimap svg) {
  background: var(--ordo-bg-panel);
}

.editor-canvas :deep(.vue-flow__minimap-mask) {
  fill: var(--ordo-hover-bg);
}

.editor-canvas :deep(.vue-flow__minimap-node) {
  fill: var(--ordo-gray-400);
}

.editor-canvas :deep(.vue-flow__controls-button svg) {
  fill: var(--ordo-text-primary);
}

/* The table sits on the grey canvas, so its rows need their own surface. */
.editor-canvas :deep(.ordo-table-toolbar) {
  background: var(--ordo-bg-toolbar);
  border-width: 0 0 1px;
  border-radius: 0;
}

.editor-canvas :deep(.ordo-decision-table__scroll) {
  margin: 0 12px;
  background: var(--ordo-bg-panel);
}

/* The one primary button on this screen is the release. */
.editor-canvas :deep(.ordo-table-toolbar__btn--primary) {
  border-color: var(--ordo-border-color);
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
}

@media (max-width: 1080px) {
  .editor-shell {
    position: relative;
  }

  .ruleset-sidebar {
    position: absolute;
    inset: 0 auto 0 0;
    width: min(260px, 80%);
    z-index: 40;
    box-shadow: var(--ordo-shadow-lg);
  }

  .ruleset-backdrop {
    display: block;
    position: absolute;
    inset: 0;
    z-index: 39;
    background: rgba(0, 0, 0, 0.3);
  }

  .bench {
    flex-wrap: wrap;
    gap: 6px 8px;
  }

  .bench__version {
    margin-right: auto;
  }

  .bench__modes {
    order: 3;
    margin: 0 auto 0 0;
  }

  .bench__actions {
    order: 4;
  }
}

@media (max-width: 720px) {
  .bench {
    padding: 6px 8px;
  }

  .bench__name {
    flex: 1;
  }

  .bench__version {
    order: 1;
    width: 100%;
    margin: 0;
  }

  .bench__state {
    margin-left: auto;
  }

  .bench__modes {
    order: 2;
    width: 100%;
  }

  .mode-btn {
    flex: 1;
    height: 32px;
  }

  .bench__actions {
    width: 100%;
  }

  .bench__actions .bench__btn {
    flex: 1;
    height: 36px;
    padding: 0 4px;
  }

  .bench__actions .bench__icon,
  .knowledge-dock {
    display: none;
  }

  .editor-canvas :deep(.vue-flow__minimap) {
    display: none;
  }
}
</style>
