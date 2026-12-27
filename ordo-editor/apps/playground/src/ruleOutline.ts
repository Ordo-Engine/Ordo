import {
  conditionToString,
  exprToString,
  Step,
  StepGroup,
  generateId,
  type RuleSet,
} from '@ordo-engine/editor-core';
import type { Text } from './locale';

// This is an ordered reading of the rule, not a simulation or a table conversion.
export function outline(rs: RuleSet, t: Text) {
  const names = new Map(rs.steps.map((s) => [s.id, s.name || s.id]));
  const target = (id: string) =>
    names.get(id) ??
    (id ? t('步骤不存在', 'Missing step', '步驟不存在') : t('未连接', 'Unconnected', '未連接'));
  return rs.steps.map((step) => {
    const paths: { label: string; next: string; otherwise?: boolean; missing?: boolean }[] = [];
    switch (step.type) {
      case 'decision':
        for (const branch of step.branches) {
          paths.push({
            label: conditionToString(branch.condition),
            next: target(branch.nextStepId),
            missing: !names.has(branch.nextStepId),
          });
        }
        paths.push({
          label: t('否则', 'Otherwise', '否則'),
          next: target(step.defaultNextStepId),
          otherwise: true,
          missing: !names.has(step.defaultNextStepId),
        });
        break;
      case 'action':
        paths.push({
          label:
            step.assignments?.map((a) => a.name + ' = ' + exprToString(a.value)).join(', ') ||
            t('执行动作', 'Action', '執行動作'),
          next: target(step.nextStepId),
          missing: !names.has(step.nextStepId),
        });
        break;
      case 'sub_rule':
        paths.push({
          label: step.refName,
          next: step.nextStepId ? target(step.nextStepId) : t('返回结果', 'Return', '回傳結果'),
        });
        break;
      case 'terminal':
        paths.push({
          label: step.code,
          next: step.output?.map((o) => o.name).join(', ') || t('结束', 'End', '結束'),
        });
    }
    return { step, paths };
  });
}

export function moveToGroup(groups: StepGroup[], stepId: string, destination?: string) {
  return groups.map((group) => {
    const ids = group.stepIds.filter((id) => id !== stepId);
    return { ...group, stepIds: group.id === destination ? [...ids, stepId] : ids };
  });
}

export function removeStep(rs: RuleSet, id: string): RuleSet {
  const detach = (target: string) => (target === id ? '' : target);
  return {
    ...rs,
    startStepId: detach(rs.startStepId),
    groups: rs.groups && moveToGroup(rs.groups, id),
    steps: rs.steps
      .filter((s) => s.id !== id)
      .map((s) => {
        if (s.type === 'terminal') return s;
        if (s.type === 'decision')
          return {
            ...s,
            branches: s.branches.map((b) => ({ ...b, nextStepId: detach(b.nextStepId) })),
            defaultNextStepId: detach(s.defaultNextStepId),
          };
        return { ...s, nextStepId: detach(s.nextStepId) };
      }),
  };
}

export function newStep(rs: RuleSet, type: Step['type'], name: string) {
  const id = generateId('step');
  switch (type) {
    case 'decision':
      return Step.decision({ id, name, branches: [], defaultNextStepId: '' });
    case 'terminal':
      return Step.terminal({ id, name, code: 'RESULT' });
    case 'action':
      return Step.action({ id, name, nextStepId: '' });
    case 'sub_rule': {
      const refName = Object.keys(rs.subRules ?? {})[0] ?? '';
      return Step.subRule({
        id,
        name,
        refName,
        assetRef: { scope: 'project', name: refName },
        nextStepId: '',
      });
    }
  }
}
