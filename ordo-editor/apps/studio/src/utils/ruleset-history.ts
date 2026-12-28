import type { RuleSet } from '@ordo-engine/editor-core';
import type { RulesetHistoryEntry } from '@/api/types';

// What only the editor writes on its own: node positions from auto-layout, edge
// style and layout direction, document timestamps.
function isEditorOnly(key: string): boolean {
  return (
    key === 'position' || key === 'createdAt' || key === 'updatedAt' || key.startsWith('_flow')
  );
}

function normalize(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(normalize);
  if (!value || typeof value !== 'object') return value;
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(value).sort()) {
    if (isEditorOnly(key)) continue;
    if (key === 'size' && 'stepIds' in value) continue; // a group's frame on the canvas
    const normalized = normalize((value as Record<string, unknown>)[key]);
    // Missing, null and empty mean the same thing here. The server fills in nulls.
    if (normalized == null) continue;
    if (typeof normalized === 'object' && Object.keys(normalized).length === 0) continue;
    out[key] = normalized;
  }
  return out;
}

/**
 * Two rulesets with the same key have the same content. Key order and what the
 * editor or server fill in on their own don't count, so just opening a ruleset in
 * flow mode doesn't mark it unsaved.
 */
export function rulesetContentKey(ruleset: RuleSet): string {
  return JSON.stringify(normalize(ruleset));
}

/** Whether `next` repeats `previous`, so that stepping between them shows no change. */
function repeats(previous: RulesetHistoryEntry, next: RulesetHistoryEntry): boolean {
  if (rulesetContentKey(previous.snapshot) === rulesetContentKey(next.snapshot)) return true;
  if (next.source !== 'save') return false;
  // Saving can renumber the draft. That isn't an edit to undo.
  const renumbered = {
    ...previous.snapshot,
    config: { ...previous.snapshot.config, version: next.snapshot.config.version },
  };
  return rulesetContentKey(renumbered) === rulesetContentKey(next.snapshot);
}

/** Releases are recorded in the history, but they are not edits of the draft. */
function isStep(entry: RulesetHistoryEntry): boolean {
  return entry.source !== 'publish';
}

// `entries` run from oldest to newest in all of these.

/** The entry one undo goes back to, or -1. */
export function undoIndex(entries: RulesetHistoryEntry[], from: number): number {
  let current = from;
  for (let i = from - 1; i >= 0; i--) {
    if (!isStep(entries[i])) continue;
    if (!repeats(entries[i], entries[current])) return i;
    current = i;
  }
  return -1;
}

/** The entry one redo goes forward to, or -1. */
export function redoIndex(entries: RulesetHistoryEntry[], from: number): number {
  let current = from;
  let found = -1;
  for (let i = from + 1; i < entries.length; i++) {
    if (!isStep(entries[i])) continue;
    if (!repeats(entries[current], entries[i])) {
      if (found !== -1) break;
      found = i;
    } else if (found !== -1) {
      found = i;
    }
    current = i;
  }
  return found;
}

/**
 * The newest entry that holds the saved draft, or -1. Entries after it are edits
 * that were never saved.
 */
export function savedDraftIndex(entries: RulesetHistoryEntry[], draft: RuleSet): number {
  const key = rulesetContentKey(draft);
  for (let i = entries.length - 1; i >= 0; i--) {
    if (isStep(entries[i]) && rulesetContentKey(entries[i].snapshot) === key) return i;
  }
  return -1;
}
