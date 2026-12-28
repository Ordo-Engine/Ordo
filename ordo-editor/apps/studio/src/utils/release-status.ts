import type {
  ReleaseExecution,
  ReleaseExecutionStatus,
  ReleaseInstanceStatus,
  ReleaseRequestStatus,
} from '@/api/types';

type Theme = 'success' | 'primary' | 'warning' | 'danger' | 'default';

/** One meaning per colour: done, running, needs somebody, went wrong, over or not started. */
export function requestTheme(status: ReleaseRequestStatus): Theme {
  if (status === 'completed' || status === 'approved') return 'success';
  if (status === 'executing') return 'primary';
  if (status === 'pending_approval') return 'warning';
  if (['rejected', 'failed', 'rollback_failed'].includes(status)) return 'danger';
  return 'default';
}

export function executionTheme(status: ReleaseExecutionStatus): Theme {
  if (status === 'completed') return 'success';
  if (status === 'failed' || status === 'rollback_failed') return 'danger';
  if (status === 'paused' || status === 'rollback_in_progress') return 'warning';
  return 'primary';
}

export function instanceTheme(status: ReleaseInstanceStatus): Theme {
  if (status === 'success') return 'success';
  if (status === 'failed') return 'danger';
  if (['dispatching', 'updating', 'verifying'].includes(status)) return 'primary';
  return 'default';
}

/** Still changing, or waiting to be resumed. */
export function isLive(execution: ReleaseExecution | null | undefined): boolean {
  return !!execution && !['completed', 'failed', 'rollback_failed'].includes(execution.status);
}

/** A run that ended with instances left over did not succeed, whatever it calls itself. */
export function executionOutcome(execution: ReleaseExecution): ReleaseExecutionStatus {
  const { failed_instances: failed = 0, pending_instances: pending = 0 } = execution.summary ?? {};
  return execution.status === 'completed' && failed + pending > 0 ? 'failed' : execution.status;
}

/** Share of instances that are done, in percent. */
export function executionProgress(execution: ReleaseExecution): number {
  const { total_instances: total = 0, succeeded_instances: done = 0 } = execution.summary ?? {};
  return total ? Math.round((done / total) * 100) : 0;
}
