import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';
import type { RuleSet } from '@ordo-engine/editor-core';

vi.hoisted(() => {
  const items = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => void items.set(key, value),
    removeItem: (key: string) => void items.delete(key),
  });
  vi.stubGlobal('navigator', { language: 'en' });
});
vi.mock('tdesign-vue-next', () => ({ MessagePlugin: { error: vi.fn() } }));

import { useAuthStore } from './auth';
import { useOrgStore } from './org';
import { useProjectStore } from './project';

function ruleset(version: string, name = 'v'): RuleSet {
  return {
    config: { name: 'refund', version },
    startStepId: 'end',
    steps: [{ id: 'end', name, type: 'terminal', code: 'OK' }],
    groups: [],
  } as unknown as RuleSet;
}

/** The platform's rules for drafts: one writer at a time, never over the live version. */
const server = {
  draft: ruleset('1.0.0'),
  seq: 1,
  live: null as string | null,
  history: [] as { source: string; snapshot: RuleSet }[],
  deployments: [] as { version: string }[],
  reply(method: string, path: string, body: any): [number, unknown] {
    if (path.endsWith('/history')) return [200, { entries: server.history }];
    if (path.includes('/deployments')) return [200, server.deployments];
    const meta = () => ({
      name: 'refund',
      draft: server.draft,
      draft_seq: server.seq,
      draft_version: server.draft.config.version,
      published_version: server.live,
    });
    if (method === 'GET') return [200, path.endsWith('/rulesets') ? [meta()] : meta()];
    if (body.expected_seq !== server.seq)
      return [409, { conflict: true, server_draft: server.draft, server_seq: server.seq }];
    if (server.live && body.ruleset.config.version === server.live)
      return [409, { error: 'New version needed', code: 'ruleset.version_bump_required' }];
    server.draft = body.ruleset;
    server.seq++;
    return [200, meta()];
  },
};

let store: ReturnType<typeof useProjectStore>;
beforeEach(async () => {
  Object.assign(server, {
    draft: ruleset('1.0.0'),
    seq: 1,
    live: null,
    history: [],
    deployments: [],
  });
  vi.stubGlobal('fetch', async (url: string, init: any = {}) => {
    const body = init.body ? JSON.parse(init.body) : undefined;
    const [status, reply] = server.reply(init.method ?? 'GET', url.split('?')[0], body);
    return new Response(JSON.stringify(reply), { status });
  });
  setActivePinia(createPinia());
  useAuthStore().token = 'token';
  useOrgStore().currentOrg = { id: 'org' } as any;
  store = useProjectStore();
  store.currentProject = { id: 'project' } as any;
  await store.openRuleset('refund');
});

const edit = (version: string, name = 'edited') =>
  store.setTabRuleset('refund', ruleset(version, name), true);

describe('saving a draft', () => {
  it('uses the stored rule name when opening and saving an older draft', async () => {
    store.closeTab('refund');
    server.draft.config.name = 'old';
    await store.openRuleset('refund');
    expect(store.activeTab?.ruleset.config.name).toBe('refund');
    store.updateActiveRuleset(server.draft);
    await store.saveRuleset('refund');
    expect(server.draft.config.name).toBe('refund');
  });

  it('moves a draft that has the live version number to the next free one', async () => {
    server.live = '1.0.0';
    server.history = [{ source: 'save', snapshot: ruleset('1.0.1') }];
    server.deployments = [{ version: '1.0.2' }];
    await store.fetchRulesets();
    edit('1.0.0');
    expect(await store.saveRuleset('refund')).toBeNull();
    expect(server.draft.config.version).toBe('1.0.3');
    expect(store.activeTab).toMatchObject({
      dirty: false,
      ruleset: { config: { version: '1.0.3' } },
    });
  });

  it('does so when the version went live after the page loaded', async () => {
    server.live = '1.0.0';
    edit('1.0.0');
    await store.saveRuleset('refund');
    expect(server.draft).toMatchObject({
      config: { version: '1.0.1' },
      steps: [{ name: 'edited' }],
    });
  });

  it('keeps a version number that was typed', async () => {
    server.live = '1.0.0';
    edit('3.0.0');
    await store.saveRuleset('refund');
    expect(server.draft.config.version).toBe('3.0.0');
  });

  it('reports a conflict without marking the draft saved', async () => {
    server.seq = 7;
    edit('1.0.0');
    expect(await store.saveRuleset('refund')).toMatchObject({ conflict: true, server_seq: 7 });
    expect(store.activeTab?.dirty).toBe(true);
  });

  it('fails when the server refuses, whatever the status', async () => {
    for (const status of [409, 422, 500]) {
      vi.stubGlobal('fetch', async () => new Response('{"error":"no"}', { status }));
      edit('1.1.0');
      await expect(store.saveRuleset('refund')).rejects.toThrow('no');
      expect(store.activeTab?.dirty).toBe(true);
    }
  });

  it('refuses a decision table with a hit policy that cannot run', async () => {
    const table = ruleset('1.1.0');
    table.config.metadata = { _table: JSON.stringify({ hitPolicy: 'collect', rows: [] }) };
    store.setTabRuleset('refund', table, true);
    await expect(store.saveRuleset('refund')).rejects.toThrow('collect');
    expect(server.seq).toBe(1);
    expect(store.activeTab?.dirty).toBe(true);
  });
});

describe('releasing under another number', () => {
  it('gives the number to the open draft and keeps unsaved edits', () => {
    const edited = ruleset('1.0.0', 'edited');
    store.updateActiveRuleset(edited);
    store.adoptVersion('refund', '1.0.1');
    expect(store.rulesets[0].version).toBe('1.0.1');
    expect(store.activeTab).toMatchObject({
      dirty: true,
      draft_seq: 1,
      ruleset: { steps: edited.steps, config: { name: 'refund', version: '1.0.1' } },
    });
  });
});

describe('restoring a version', () => {
  it('gives released content the next free number after the draft', async () => {
    Object.assign(server, { live: '1.0.0', draft: ruleset('1.1.0', 'draft'), seq: 4 });
    server.history = [
      { source: 'save', snapshot: ruleset('1.1.0', 'draft') },
      { source: 'publish', snapshot: ruleset('1.0.0', 'live') },
    ];
    const result = await store.restoreDraft('refund', ruleset('1.0.0', 'live'));
    expect(result.conflict).toBeNull();
    expect(server.draft).toMatchObject({ config: { version: '1.1.1' }, steps: [{ name: 'live' }] });
  });

  it('keeps the number of a version that was never released', async () => {
    Object.assign(server, { live: '1.0.0', draft: ruleset('1.2.0'), seq: 4 });
    server.history = [{ source: 'save', snapshot: ruleset('1.1.0') }];
    await store.restoreDraft('refund', ruleset('1.1.0', 'older'));
    expect(server.draft).toMatchObject({
      config: { version: '1.1.0' },
      steps: [{ name: 'older' }],
    });
  });

  it('shows the restored content in an open tab, but keeps unsaved edits', async () => {
    await store.restoreDraft('refund', ruleset('1.0.0', 'restored'));
    expect(store.activeTab).toMatchObject({
      draft_seq: 2,
      ruleset: { steps: [{ name: 'restored' }] },
    });
    edit('1.0.0', 'mine');
    await store.restoreDraft('refund', ruleset('1.0.0', 'again'));
    expect(store.activeTab).toMatchObject({ draft_seq: 2, ruleset: { steps: [{ name: 'mine' }] } });
  });

  it('fails when the server refuses', async () => {
    const reply = server.reply;
    vi.stubGlobal('fetch', async (url: string, init: any = {}) => {
      if (init.method === 'PUT') return new Response('{"error":"refused"}', { status: 409 });
      return new Response(JSON.stringify(reply('GET', url.split('?')[0], undefined)[1]));
    });
    await expect(store.restoreDraft('refund', ruleset('1.0.0'))).rejects.toThrow('refused');
  });
});
