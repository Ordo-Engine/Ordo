import { expect, it } from 'vitest';
import type { RulesetHistoryEntry } from '@/api/types';
import { checkpointVersions, highestVersion, nextUnusedVersion } from './ruleset-version';

it('counts up the last number and skips the ones already used', () => {
  expect(nextUnusedVersion('1.0.0', [])).toBe('1.0.1');
  expect(nextUnusedVersion('1.0.0', ['1.0.0', '1.0.1', '1.0.2'])).toBe('1.0.3');
  expect(nextUnusedVersion('1.0.9', ['1.0.10'])).toBe('1.0.11');
  expect(nextUnusedVersion('v3', [])).toBe('v4');
  expect(nextUnusedVersion('2.0.0-rc1', [])).toBe('2.0.0-rc2');
  expect(nextUnusedVersion('draft', [])).toBeNull();
});

it('compares versions by number', () => {
  expect(highestVersion(['1.9.0', '1.10.0', '1.2.3'])).toBe('1.10.0');
  expect(highestVersion(['1.0', '1.0.1'])).toBe('1.0.1');
});

it('takes saved and released versions as used, but not typed ones', () => {
  const entry = (source: string, version: string) =>
    ({ source, snapshot: { config: { version } } }) as RulesetHistoryEntry;
  expect(
    checkpointVersions([
      entry('publish', '1.0.0'),
      entry('save', '1.0.1(2)'),
      entry('edit', '9.9.9'),
      entry('sync', '8.8.8'),
    ])
  ).toEqual(['1.0.0', '1.0.1']);
});
