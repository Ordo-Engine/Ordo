import { describe, expect, it } from 'vitest';
import type { RuleSet } from '@ordo-engine/editor-core';
import type { RulesetHistoryEntry, RulesetHistorySource } from '@/api/types';
import { redoIndex, rulesetContentKey, savedDraftIndex, undoIndex } from './ruleset-history';

function ruleset(threshold: number, version = '1.0.0', extra = {}): RuleSet {
  return {
    config: { name: 'refund', version, ...extra },
    startStepId: 'check',
    steps: [{ id: 'check', name: String(threshold), type: 'terminal', code: 'OK' }],
  } as RuleSet;
}
let id = 0;
function entry(source: RulesetHistorySource, snapshot: RuleSet) {
  return { id: String(++id), source, snapshot, action: source } as RulesetHistoryEntry;
}
function walk(
  step: typeof undoIndex,
  entries: RulesetHistoryEntry[],
  from: number
): (string | undefined)[] {
  const seen = [];
  for (let i = step(entries, from); i !== -1; i = step(entries, i))
    seen.push(entries[i].snapshot.steps[0].name);
  return seen;
}

describe('undo steps', () => {
  // Every edit is recorded, and saving records it once more.
  const entries = [
    entry('create', ruleset(100)),
    entry('publish', ruleset(100)),
    entry('edit', ruleset(150, '1.1.0')),
    entry('edit', ruleset(180, '1.1.0')),
    entry('save', ruleset(180, '1.1.0')),
    entry('edit', ruleset(200, '1.1.0')),
    entry('save', ruleset(200, '1.1.0')),
  ];

  it('go back one change at a time, newest first', () => {
    expect(walk(undoIndex, entries, 6)).toEqual(['180', '150', '100']);
  });

  it('come forward again the same way', () => {
    expect(walk(redoIndex, entries, 0)).toEqual(['150', '180', '200']);
    expect(redoIndex(entries, 0)).toBe(2);
    // Lands on the save, so the version number it got is kept.
    expect(redoIndex(entries, 2)).toBe(4);
  });

  it('do not count a version number that saving picked', () => {
    const renumbered = [
      entry('save', ruleset(100, '1.0.0')),
      entry('edit', ruleset(200, '1.0.0')),
      entry('save', ruleset(200, '1.0.1')),
    ];
    expect(undoIndex(renumbered, 2)).toBe(0);
    expect(redoIndex(renumbered, 0)).toBe(2);
  });

  it('do count a version number that was typed', () => {
    const typed = [
      entry('save', ruleset(100, '1.0.0')),
      entry('edit', ruleset(100, '2.0.0')),
      entry('save', ruleset(100, '2.0.0')),
    ];
    expect(undoIndex(typed, 2)).toBe(0);
  });

  it('end where there is nothing older', () => {
    expect(undoIndex([entry('sync', ruleset(1))], 0)).toBe(-1);
    expect(undoIndex([entry('publish', ruleset(1)), entry('sync', ruleset(1))], 1)).toBe(-1);
    expect(undoIndex([], -1)).toBe(-1);
  });
});

describe('the saved draft in the history', () => {
  it('is found below edits that were never saved', () => {
    const entries = [
      entry('save', ruleset(100)),
      entry('edit', ruleset(200)),
      entry('save', ruleset(200)),
      entry('edit', ruleset(300)),
    ];
    const at = savedDraftIndex(entries, ruleset(200));
    expect(at).toBe(2);
    expect(walk(undoIndex, entries, at)).toEqual(['100']);
    expect(walk(redoIndex, entries, at)).toEqual(['300']);
  });

  it('is found when the server filled in empty fields', () => {
    const fromServer = ruleset(200, '1.0.0', { description: null, tags: [], metadata: {} });
    expect(savedDraftIndex([entry('save', ruleset(200))], fromServer)).toBe(0);
    expect(savedDraftIndex([entry('save', ruleset(100))], fromServer)).toBe(-1);
  });
});

it('compares content, not layout', () => {
  const moved = ruleset(1);
  (moved.steps[0] as any).position = { x: 1, y: 2 };
  expect(rulesetContentKey(moved)).toBe(rulesetContentKey(ruleset(1)));
  const framed = { ...ruleset(1), groups: [{ id: 'g', stepIds: [], size: { width: 9 } }] };
  const unframed = { ...ruleset(1), groups: [{ id: 'g', stepIds: [] }] };
  expect(rulesetContentKey(framed as any)).toBe(rulesetContentKey(unframed as any));
  expect(rulesetContentKey(ruleset(2))).not.toBe(rulesetContentKey(ruleset(1)));
});
