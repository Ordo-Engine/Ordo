import { describe, expect, it } from 'vitest';
import type { ReleaseRequest, ReleaseRequestHistoryEntry, RulesetDeployment } from '@/api/types';
import { DEPLOYMENT_LIMIT, liveDeployments, releaseBaseline } from './release-baseline';

const at = (minute: number) => new Date(Date.UTC(2026, 0, 1, 0, minute)).toISOString();

const deployment = (version: string, minute: number, env = 'prod', status = 'success') =>
  ({
    id: `${env}-${version}-${minute}`,
    version,
    environment_id: env,
    deployed_at: at(minute),
    status,
  }) as RulesetDeployment;

const request = (status: string, rollback: string | null = '1.0.0', env = 'prod') =>
  ({
    environment_id: env,
    status,
    created_at: at(10),
    updated_at: at(20),
    version_diff: { from_version: rollback, rollback_version: rollback },
  }) as ReleaseRequest;

const executedAt = (minute: number) =>
  [
    { scope: 'request', created_at: at(10) },
    { scope: 'execution', created_at: at(minute) },
    { scope: 'execution', created_at: at(minute + 5) },
  ] as ReleaseRequestHistoryEntry[];

describe('releaseBaseline', () => {
  it('takes what is live in the environment of the request', () => {
    const list = [deployment('2.0.0', 5, 'staging'), deployment('1.0.0', 1)];
    expect(releaseBaseline(request('pending_approval'), [], list)).toMatchObject({
      live: { version: '1.0.0' },
      submittedAgainst: null,
      canRollBack: true,
    });
  });

  it('is a first release where the ruleset only ran elsewhere', () => {
    const list = [deployment('1.0.0', 1, 'staging'), deployment('1.0.0', 2, 'prod', 'failed')];
    expect(releaseBaseline(request('pending_approval'), [], list)).toEqual({
      live: null,
      submittedAgainst: null,
      canRollBack: false,
    });
  });

  it('follows the live version while the request waits, and says so', () => {
    const list = [deployment('1.0.5', 15), deployment('1.0.0', 1)];
    for (const status of ['pending_approval', 'approved']) {
      expect(releaseBaseline(request(status), [], list)).toMatchObject({
        live: { version: '1.0.5' },
        submittedAgainst: '1.0.0',
      });
    }
  });

  it('keeps what a finished release replaced, also after a rollback', () => {
    const list = [deployment('1.0.0', 30), deployment('1.1.0', 13), deployment('1.0.0', 1)];
    for (const status of ['completed', 'rolled_back']) {
      expect(releaseBaseline(request(status), executedAt(12), list)?.live?.deployed_at).toBe(at(1));
    }
  });

  it('keeps what was live when a request was turned down', () => {
    const list = [deployment('1.0.5', 25), deployment('1.0.0', 1)];
    expect(releaseBaseline(request('rejected'), [], list)?.live?.version).toBe('1.0.0');
  });

  it('does not call it a first release when older deployments were left out', () => {
    const list = Array.from({ length: DEPLOYMENT_LIMIT }, (_, i) =>
      deployment(`1.0.${i}`, i, 'staging')
    );
    expect(releaseBaseline(request('pending_approval'), [], list)).toBeNull();
  });
});

it('finds the newest successful deployment of each environment', () => {
  const list = [
    deployment('1.0.2', 9, 'prod', 'failed'),
    deployment('1.0.0', 1),
    deployment('1.0.1', 5),
    deployment('1.0.0', 3, 'staging'),
  ];
  expect(liveDeployments(list).map((d) => [d.environment_id, d.version])).toEqual([
    ['prod', '1.0.1'],
    ['staging', '1.0.0'],
  ]);
});
