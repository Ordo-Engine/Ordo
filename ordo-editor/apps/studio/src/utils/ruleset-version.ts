import type { RulesetHistoryEntry } from '@/api/types';

const CHECKPOINT_SOURCES = new Set(['create', 'save', 'restore', 'publish']);

export interface CheckpointVersionEntry {
  entry: RulesetHistoryEntry;
  version: string;
  subversion: number;
  display_version: string;
}

export function stripVersionSuffix(version?: string | null) {
  return (version ?? '').replace(/\(\d+\)\s*$/, '').trim();
}

export function extractRulesetVersion(snapshot?: Record<string, any> | null) {
  const version = stripVersionSuffix(snapshot?.config?.version);
  return version || 'draft';
}

export function formatRulesetVersion(version?: string | null, subversion?: number | null) {
  const baseVersion = stripVersionSuffix(version) || 'draft';
  if (!subversion || subversion < 1) return baseVersion;
  return `${baseVersion}(${subversion})`;
}

export function buildCheckpointVersionEntries(entries: RulesetHistoryEntry[]) {
  const checkpoints = entries
    .filter((entry) => CHECKPOINT_SOURCES.has(entry.source))
    .map((entry) => ({
      entry,
      version: extractRulesetVersion(entry.snapshot as Record<string, any>),
    }))
    .reverse();

  const counters = new Map<string, number>();

  const withSubversion = checkpoints.map(({ entry, version }) => {
    const nextSubversion = (counters.get(version) ?? 0) + 1;
    counters.set(version, nextSubversion);
    return {
      entry,
      version,
      subversion: nextSubversion,
      display_version: formatRulesetVersion(version, nextSubversion),
    } satisfies CheckpointVersionEntry;
  });

  return withSubversion.reverse();
}

export function getCurrentVersionDisplay(entries: RulesetHistoryEntry[], version?: string | null) {
  const baseVersion = stripVersionSuffix(version);
  if (!baseVersion) return 'draft';

  const matches = buildCheckpointVersionEntries(entries).filter(
    (item) => item.version === baseVersion
  );
  if (matches.length === 0) return baseVersion;
  return matches[0].display_version;
}

/** Version numbers that history shows were saved or released. Typing one is not using it. */
export function checkpointVersions(entries: RulesetHistoryEntry[]): string[] {
  return entries
    .filter((entry) => CHECKPOINT_SOURCES.has(entry.source))
    .map((entry) => stripVersionSuffix(entry.snapshot?.config?.version));
}

/** Counts up the last number in a version until nobody has used it: 1.0.0 → 1.0.1. */
export function nextUnusedVersion(version: string, used: Iterable<string>): string | null {
  const taken = new Set(used);
  const parts = /^(.*?)(\d+)(\D*)$/.exec(version);
  if (!parts) return null;
  const [, before, last, after] = parts;
  for (let n = Number(last) + 1; ; n++) {
    const next = `${before}${n}${after}`;
    if (!taken.has(next)) return next;
  }
}

/** The highest version, comparing number by number: 1.10.0 is above 1.9.0. */
export function highestVersion(versions: string[]): string {
  const numbers = (version: string) => (version.match(/\d+/g) ?? []).map(Number);
  return versions.reduce((highest, version) => {
    const [a, b] = [numbers(highest), numbers(version)];
    for (let i = 0; i < Math.max(a.length, b.length); i++) {
      const difference = (b[i] ?? 0) - (a[i] ?? 0);
      if (difference) return difference > 0 ? version : highest;
    }
    return highest;
  });
}
