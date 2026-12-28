import type { ReleaseRequest, ReleaseRequestHistoryEntry, RulesetDeployment } from '@/api/types';

/** How many deployments of a ruleset are looked through, over all environments. */
export const DEPLOYMENT_LIMIT = 200;

export interface ReleaseBaseline {
  /** What the release replaces. Null when this environment never ran the ruleset. */
  live: RulesetDeployment | null;
  /** The live version when the request was submitted, if another one took its place since. */
  submittedAgainst: string | null;
  /** The environment has a deployment to go back to. The server refuses to roll back without. */
  canRollBack: boolean;
}

/**
 * What a release request replaces in its own environment.
 *
 * The request's `version_diff` and `content_diff` can't answer that: they are made
 * on submission, and for an environment without this ruleset the server compares
 * with a version from another environment. So look it up in the deployments: as of
 * now while the request can still be released, else as of when it was released.
 *
 * Returns null when the answer may lie further back than the deployments given.
 */
export function releaseBaseline(
  request: ReleaseRequest,
  history: ReleaseRequestHistoryEntry[],
  deployments: RulesetDeployment[]
): ReleaseBaseline | null {
  const own = deployments
    .filter((d) => d.environment_id === request.environment_id && d.status === 'success')
    .sort((a, b) => Date.parse(b.deployed_at) - Date.parse(a.deployed_at));
  const complete = deployments.length < DEPLOYMENT_LIMIT;
  const before = (time: number) => own.find((d) => Date.parse(d.deployed_at) <= time) ?? null;

  const submitted = before(Date.parse(request.created_at));
  let live: RulesetDeployment | null = own[0] ?? null;
  if (!['draft', 'pending_approval', 'approved'].includes(request.status)) {
    const times = history
      .filter((entry) => entry.scope === 'execution')
      .map((entry) => Date.parse(entry.created_at));
    // A request that was turned down is over since its last update.
    live = before(times.length ? Math.min(...times) : Date.parse(request.updated_at ?? ''));
  }
  if (!live && !complete) return null;

  const rollbackVersion = request.version_diff.rollback_version ?? request.rollback_version;
  return {
    live,
    submittedAgainst: submitted && live && submitted.id !== live.id ? submitted.version : null,
    canRollBack:
      !!rollbackVersion &&
      (own.some((d) => d.version === rollbackVersion) || (!complete && !!submitted)),
  };
}

/** The newest successful deployment of a ruleset in each environment. */
export function liveDeployments(deployments: RulesetDeployment[]): RulesetDeployment[] {
  const newest = new Map<string, RulesetDeployment>();
  for (const item of deployments) {
    if (item.status !== 'success') continue;
    const known = newest.get(item.environment_id);
    if (!known || Date.parse(item.deployed_at) > Date.parse(known.deployed_at)) {
      newest.set(item.environment_id, item);
    }
  }
  return [...newest.values()];
}
