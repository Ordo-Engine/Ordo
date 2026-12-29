import { defineStore } from 'pinia';
import { ref, computed } from 'vue';
import { MessagePlugin } from 'tdesign-vue-next';
import {
  projectApi,
  rulesetDraftApi,
  rulesetHistoryApi,
  subRuleApi,
  type PlatformApiError,
} from '@/api/platform-client';
import { UnreachableError } from '@/api/connection';
import { i18n } from '@/i18n';
import { normalizeRuleset } from '@/utils/ruleset';
import { stripRuntimeGeneratedArtifacts } from '@/utils/ruleset';
import {
  checkpointVersions,
  highestVersion,
  nextUnusedVersion,
  stripVersionSuffix,
} from '@/utils/ruleset-version';
import { useAuthStore } from './auth';
import { useOrgStore } from './org';
import type {
  DraftConflictResponse,
  Project,
  ProjectRuleset,
  ProjectRulesetMeta,
  RuleSetInfo,
  SubRuleScope,
} from '@/api/types';
import type { RuleSet } from '@ordo-engine/editor-core';

const CURRENT_PROJECT_KEY = 'ordo_studio_current_project';

export interface OpenTab {
  name: string;
  ruleset: RuleSet;
  dirty: boolean;
  /** Platform draft sequence number for optimistic locking */
  draft_seq: number;
  /** 'sub_rule' when this tab holds a managed SubRule asset draft */
  kind?: 'sub_rule';
  /** SubRule asset scope (only set when kind === 'sub_rule') */
  subRuleScope?: SubRuleScope;
}

/** A draft as saved, or the conflict that kept it from being saved. */
export type DraftSaveResult =
  | { conflict: DraftConflictResponse }
  | { conflict: null; draft: ProjectRuleset; ruleset: RuleSet };

export const useProjectStore = defineStore('project', () => {
  const auth = useAuthStore();
  const orgStore = useOrgStore();

  const projects = ref<Project[]>([]);
  const currentProject = ref<Project | null>(null);
  const rulesets = ref<RuleSetInfo[]>([]);
  const draftMetas = ref<ProjectRulesetMeta[]>([]);
  // Non-null when the last ruleset load failed — lets the UI distinguish a real
  // empty project from a load error (which previously both rendered as "empty").
  const rulesetsError = ref<string | null>(null);
  const openTabs = ref<OpenTab[]>([]);
  const activeTabName = ref<string | null>(null);
  const loading = ref(false);

  const currentProjectId = computed(() => currentProject.value?.id ?? null);
  const activeTab = computed(
    () => openTabs.value.find((t) => t.name === activeTabName.value) ?? null
  );

  function rebuildRulesets() {
    rulesets.value = draftMetas.value
      .map<RuleSetInfo>((draft) => ({
        name: draft.name,
        version: draft.draft_version ?? draft.published_version ?? '1.0.0',
        published_version: draft.published_version,
        description: '',
      }))
      .sort((left, right) => left.name.localeCompare(right.name));
  }

  function upsertDraftMeta(meta: ProjectRulesetMeta) {
    const index = draftMetas.value.findIndex((item) => item.name === meta.name);
    if (index === -1) {
      draftMetas.value.push(meta);
    } else {
      draftMetas.value[index] = meta;
    }
    rebuildRulesets();
  }

  function pickDraftMeta(ruleset: ProjectRuleset): ProjectRulesetMeta {
    return {
      id: ruleset.id,
      project_id: ruleset.project_id,
      name: ruleset.name,
      draft_seq: ruleset.draft_seq,
      draft_updated_at: ruleset.draft_updated_at,
      draft_updated_by: ruleset.draft_updated_by,
      draft_version: ruleset.draft_version,
      published_version: ruleset.published_version,
      published_at: ruleset.published_at,
      created_at: ruleset.created_at,
    };
  }

  async function fetchProjects(orgId: string) {
    if (!auth.token) return;
    loading.value = true;
    try {
      projects.value = await projectApi.list(auth.token, orgId);
      const savedId = localStorage.getItem(CURRENT_PROJECT_KEY);
      if (!currentProject.value && projects.value.length > 0) {
        const target = projects.value.find((p) => p.id === savedId) ?? projects.value[0];
        await selectProject(target);
      }
    } finally {
      loading.value = false;
    }
  }

  async function selectProject(project: Project) {
    const changed = currentProject.value?.id !== project.id;
    currentProject.value = project;
    localStorage.setItem(CURRENT_PROJECT_KEY, project.id);
    if (changed) {
      // Switching to a different project: drop the previous project's open tabs,
      // drafts, and metadata. Otherwise those tabs linger across the switch and a
      // save writes the old project's ruleset into the new one (silent
      // cross-project corruption), and the editor's "auto-open first ruleset"
      // guard (openTabs.length === 0) never fires for the new project.
      openTabs.value = [];
      activeTabName.value = null;
      draftMetas.value = [];
      rulesets.value = [];
      rulesetsError.value = null;
    }
    await fetchRulesets();
  }

  async function fetchRulesets() {
    if (!auth.token || !currentProject.value) return;
    const org = orgStore.currentOrg;
    if (org) {
      try {
        draftMetas.value = await rulesetDraftApi.list(auth.token, org.id, currentProject.value.id);
        rulesetsError.value = null;
      } catch (e: any) {
        // Surface the failure instead of silently rendering an empty project —
        // an empty list must mean "no rulesets", not "the load failed".
        const msg = e?.message || 'Failed to load rulesets';
        rulesetsError.value = msg;
        // What was loaded before is still true when the server can't be reached,
        // and the shell already says so.
        if (!(e instanceof UnreachableError)) {
          draftMetas.value = [];
          MessagePlugin.error(msg);
        }
      }
    } else {
      draftMetas.value = [];
    }

    rebuildRulesets();
  }

  async function openRuleset(name: string) {
    if (!auth.token || !currentProject.value) return;
    // Already open?
    const existing = openTabs.value.find((t) => t.name === name);
    if (existing) {
      activeTabName.value = name;
      return;
    }

    const org = orgStore.currentOrg;
    if (!org) throw new Error('No active org');
    const draft = await rulesetDraftApi.get(auth.token, org.id, currentProject.value.id, name);
    const ruleset = normalizeRuleset(draft.draft, name);
    // Older forms let people edit config.name without renaming the rule.
    ruleset.config = { ...ruleset.config, name };
    const draft_seq = draft.draft_seq;
    upsertDraftMeta(pickDraftMeta(draft));

    openTabs.value.push({ name, ruleset, dirty: false, draft_seq });
    activeTabName.value = name;
  }

  async function openSubRule(name: string, scope: SubRuleScope = 'project') {
    if (!auth.token || !currentProject.value) return;
    const tabName = `§${name}`;
    const existing = openTabs.value.find((t) => t.name === tabName);
    if (existing) {
      activeTabName.value = tabName;
      return;
    }
    const org = orgStore.currentOrg;
    if (!org) throw new Error('No active org');
    const asset =
      scope === 'org'
        ? await subRuleApi.getOrg(auth.token, org.id, name)
        : await subRuleApi.getProject(auth.token, org.id, currentProject.value.id, name);
    const ruleset = normalizeRuleset(asset.draft, name);
    openTabs.value.push({
      name: tabName,
      ruleset,
      dirty: false,
      draft_seq: asset.draft_seq,
      kind: 'sub_rule',
      subRuleScope: scope,
    });
    activeTabName.value = tabName;
  }

  function updateActiveRuleset(ruleset: RuleSet) {
    const tab = openTabs.value.find((t) => t.name === activeTabName.value);
    if (tab) {
      tab.ruleset = ruleset;
      tab.dirty = true;
    }
  }

  function setTabRuleset(name: string, ruleset: RuleSet, dirty = true) {
    const tab = openTabs.value.find((t) => t.name === name);
    if (!tab) return;
    tab.ruleset = ruleset;
    tab.dirty = dirty;
  }

  function draftScope(name: string) {
    if (!auth.token || !currentProject.value) throw new Error('No active project');
    const org = orgStore.currentOrg;
    if (!org) throw new Error('No active org');
    return [auth.token, org.id, currentProject.value.id, name] as const;
  }

  /** Version numbers this ruleset was saved or released with. */
  async function loadVersions(name: string) {
    const scope = draftScope(name);
    const [token, , projectId] = scope;
    const [history, deployments] = await Promise.all([
      rulesetHistoryApi.list(token, projectId, name),
      // The history only goes back so far. Not everybody may see deployments.
      rulesetDraftApi.listDeployments(...scope, 200).catch(() => []),
    ]);
    const deployed = deployments.map((item) => stripVersionSuffix(item.version));
    const published = history.entries.filter((entry) => entry.source === 'publish');
    return {
      used: [...checkpointVersions(history.entries), ...deployed],
      released: [...checkpointVersions(published), ...deployed],
    };
  }

  /** The ruleset with the next version number after `from` that nobody has used. */
  function renumber(ruleset: RuleSet, from: string, used: string[]): RuleSet {
    const version = nextUnusedVersion(from, used);
    if (!version) {
      throw new Error(i18n.global.t('editor.versionBumpRequired', { version: from }));
    }
    return { ...ruleset, config: { ...ruleset.config, version } };
  }

  /**
   * Saves a draft. The live version can't be saved over, so a draft that still has
   * its number gets the next free one. Throws unless the draft was saved or
   * somebody else saved first.
   */
  async function saveDraft(
    name: string,
    ruleset: RuleSet,
    expectedSeq: number
  ): Promise<DraftSaveResult> {
    const scope = draftScope(name);
    ruleset = { ...ruleset, config: { ...ruleset.config, name } };
    const version = stripVersionSuffix(ruleset.config.version);
    const bump = async () => renumber(ruleset, version, (await loadVersions(name)).used);
    const save = async (next: RuleSet): Promise<DraftSaveResult> => {
      const result = await rulesetDraftApi.save(...scope, {
        ruleset: next,
        expected_seq: expectedSeq,
      });
      if ('conflict' in result) return { conflict: result };
      upsertDraftMeta(pickDraftMeta(result));
      return { conflict: null, draft: result, ruleset: next };
    };

    const live = draftMetas.value.find((item) => item.name === name)?.published_version;
    if (version && version === stripVersionSuffix(live)) return save(await bump());
    try {
      return await save(ruleset);
    } catch (error) {
      if ((error as PlatformApiError).code !== 'ruleset.version_bump_required') throw error;
      // It went live after this page loaded.
      upsertDraftMeta(pickDraftMeta(await rulesetDraftApi.get(...scope)));
      return save(await bump());
    }
  }

  /**
   * Makes an earlier snapshot the draft again. A number that was already released
   * stays with that release: the restored content gets the next free one.
   */
  async function restoreDraft(name: string, snapshot: unknown): Promise<DraftSaveResult> {
    const current = await rulesetDraftApi.get(...draftScope(name));
    upsertDraftMeta(pickDraftMeta(current));
    let ruleset = normalizeRuleset(snapshot, name);
    const version = stripVersionSuffix(ruleset.config.version);
    const live = stripVersionSuffix(current.published_version);
    const { used, released } = await loadVersions(name);
    if (version === live || released.includes(version)) {
      const known = [version, live, stripVersionSuffix(current.draft_version)].filter(Boolean);
      ruleset = renumber(ruleset, highestVersion(known), [...used, ...known]);
    }
    const result = await saveDraft(name, ruleset, current.draft_seq);
    const tab = openTabs.value.find((item) => item.name === name);
    // An open tab still shows what was there before. Unsaved edits are kept, and
    // saving those reports the conflict.
    if (result.conflict === null && tab && !tab.dirty) {
      tab.ruleset = result.ruleset;
      tab.draft_seq = result.draft.draft_seq;
    }
    return result;
  }

  /**
   * Save as draft via platform API (optimistic locking).
   * Returns null on success or a DraftConflictResponse if there's a seq conflict.
   */
  async function saveRuleset(name: string): Promise<DraftConflictResponse | null> {
    if (!auth.token || !currentProject.value) throw new Error('No active project');
    const tab = openTabs.value.find((t) => t.name === name);
    if (!tab) throw new Error('Ruleset not open');

    const org = orgStore.currentOrg;
    if (!org) throw new Error('No active org');

    if (tab.kind === 'sub_rule') {
      const assetName = name.startsWith('§') ? name.slice(1) : name;
      const sanitizedRuleset = stripRuntimeGeneratedArtifacts(tab.ruleset);
      const asset =
        tab.subRuleScope === 'org'
          ? await subRuleApi.saveOrg(auth.token, org.id, assetName, {
              name: assetName,
              draft: sanitizedRuleset as any,
              input_schema: [],
              output_schema: [],
              expected_seq: tab.draft_seq,
            })
          : await subRuleApi.saveProject(auth.token, org.id, currentProject.value.id, assetName, {
              name: assetName,
              draft: sanitizedRuleset as any,
              input_schema: [],
              output_schema: [],
              expected_seq: tab.draft_seq,
            });
      tab.ruleset = sanitizedRuleset;
      tab.dirty = false;
      tab.draft_seq = asset.draft_seq;
      return null;
    }

    const sanitizedRuleset = stripRuntimeGeneratedArtifacts(tab.ruleset);
    const result = await saveDraft(name, sanitizedRuleset, tab.draft_seq);
    if (result.conflict) return result.conflict;

    tab.ruleset = result.ruleset;
    tab.dirty = false;
    tab.draft_seq = result.draft.draft_seq;
    return null;
  }

  /** The server released a draft under another number than it had, and renumbered it. */
  function adoptVersion(name: string, version: string) {
    const meta = draftMetas.value.find((item) => item.name === name);
    if (meta) upsertDraftMeta({ ...meta, draft_version: version });
    const tab = openTabs.value.find((item) => item.name === name);
    if (tab) {
      tab.ruleset = { ...tab.ruleset, config: { ...tab.ruleset.config, version } };
    }
  }

  async function createRuleset(ruleset: RuleSet) {
    if (!auth.token || !currentProject.value) throw new Error('No active project');
    const org = orgStore.currentOrg;
    const name = ruleset.config.name?.trim();
    if (!org) throw new Error('No active org');
    if (!name) throw new Error('Ruleset name is required');

    const result = await rulesetDraftApi.save(auth.token, org.id, currentProject.value.id, name, {
      ruleset: { ...ruleset, config: { ...ruleset.config, name } },
      expected_seq: 0,
    });
    if ('conflict' in result) {
      throw new Error('Ruleset already exists');
    }
    await fetchRulesets();
  }

  async function deleteRuleset(name: string) {
    if (!auth.token || !currentProject.value) throw new Error('No active project');
    const org = orgStore.currentOrg;
    if (!org) throw new Error('No active org');
    await rulesetDraftApi.delete(auth.token, org.id, currentProject.value.id, name);
    closeTab(name);
    await fetchRulesets();
  }

  function closeTab(name: string) {
    const idx = openTabs.value.findIndex((t) => t.name === name);
    if (idx === -1) return;
    openTabs.value.splice(idx, 1);
    if (activeTabName.value === name) {
      activeTabName.value = openTabs.value[Math.max(0, idx - 1)]?.name ?? null;
    }
  }

  async function createProject(orgId: string, name: string, description?: string) {
    if (!auth.token) throw new Error('Not authenticated');
    const p = await projectApi.create(auth.token, orgId, name, description);
    projects.value.push(p);
    return p;
  }

  async function deleteProject(orgId: string, projectId: string) {
    if (!auth.token) throw new Error('Not authenticated');
    await projectApi.delete(auth.token, orgId, projectId);
    projects.value = projects.value.filter((p) => p.id !== projectId);
    if (currentProject.value?.id === projectId) {
      currentProject.value = null;
      rulesets.value = [];
      draftMetas.value = [];
      openTabs.value = [];
      activeTabName.value = null;
    }
  }

  return {
    projects,
    currentProject,
    currentProjectId,
    rulesets,
    draftMetas,
    rulesetsError,
    openTabs,
    activeTabName,
    activeTab,
    loading,
    fetchProjects,
    selectProject,
    fetchRulesets,
    openRuleset,
    openSubRule,
    updateActiveRuleset,
    setTabRuleset,
    saveDraft,
    restoreDraft,
    saveRuleset,
    adoptVersion,
    createRuleset,
    deleteRuleset,
    closeTab,
    createProject,
    deleteProject,
  };
});
