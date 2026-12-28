import { describe, expect, it } from 'vitest';
import { Condition, Expr, Step, type RuleSet } from '@ordo-engine/editor-core';
import { diffRulesets } from './ruleset-diff';

const amount = (limit: number) =>
  Condition.simple(Expr.variable('$.order.amount'), 'lte', Expr.number(limit));

function rules(limit = 100): RuleSet {
  return {
    config: { name: 'refund', version: '1.0.0' },
    startStepId: 'limit',
    steps: [
      Step.decision({
        id: 'limit',
        name: 'Limit',
        branches: [
          Step.branch({ id: 'small', condition: amount(limit), nextStepId: 'auto' }),
          Step.branch({ id: 'tiny', condition: amount(1), nextStepId: 'manual' }),
        ],
        defaultNextStepId: 'manual',
      }),
      Step.terminal({ id: 'auto', name: 'Auto', code: 'AUTO' }),
      Step.terminal({ id: 'manual', name: 'Manual', code: 'MANUAL' }),
    ],
  };
}

const NOTHING = { steps: [], config: [], subRules: [], unknownSubRules: [] };
const LIMIT_CHANGE = {
  field: 'condition',
  key: '#1',
  before: '$.order.amount <= 100',
  after: '$.order.amount <= 200',
};

describe('diffRulesets', () => {
  it('shows the old and new value of a changed threshold', () => {
    const { steps, config } = diffRulesets(rules(100), rules(200));
    expect(config).toEqual([]);
    expect(steps).toMatchObject([{ id: 'limit', kind: 'modified', changes: [LIMIT_CHANGE] }]);
  });

  it('ignores canvas layout, version numbers, empty values and key order', () => {
    const moved = rules();
    moved.config = {
      version: '1.0.1',
      name: 'refund',
      tags: [],
      metadata: { _flowLayoutDirection: 'BT' },
    };
    moved.steps = moved.steps.map((s, i) => ({ ...s, position: { x: i, y: i } }));
    (moved.steps[1] as { output?: unknown[] }).output = [];
    expect(diffRulesets(rules(), moved)).toEqual(NOTHING);
  });

  it('reports a new branch order, because the first match wins', () => {
    const next = rules();
    const decision = next.steps[0];
    if (decision.type === 'decision') decision.branches.reverse();
    const { steps } = diffRulesets(rules(), next);
    expect(steps[0].changes.map((c) => c.field)).toEqual(['order']);
  });

  it('reports added and removed steps and a new start', () => {
    const next = rules();
    next.steps = [...next.steps.slice(0, 2), Step.terminal({ id: 'n', name: 'New', code: 'N' })];
    next.startStepId = 'auto';
    const diff = diffRulesets(rules(), next);
    expect(diff.steps.map((s) => [s.id, s.kind])).toContainEqual(['n', 'added']);
    expect(diff.steps.map((s) => [s.id, s.kind])).toContainEqual(['manual', 'removed']);
    expect(diff.config).toEqual([{ field: 'start', before: 'Limit', after: 'Auto' }]);
  });

  it('treats everything as new without a version to compare with', () => {
    const { steps, config } = diffRulesets(null, rules());
    expect(steps.map((s) => s.kind)).toEqual(['added', 'added', 'added']);
    expect(config).toEqual([]);
  });

  it('lists each branch with where it goes, then what happens otherwise', () => {
    const { changes } = diffRulesets(null, rules()).steps[0];
    expect(changes.map(({ field, key, after }) => [field, key, after])).toEqual([
      ['condition', '#1', '$.order.amount <= 100'],
      ['target', '#1', 'Auto'],
      ['condition', '#2', '$.order.amount <= 1'],
      ['target', '#2', 'Manual'],
      ['otherwise', undefined, 'Manual'],
    ]);
  });

  it('never hides a difference it cannot describe, also next to one it can', () => {
    const next = rules(200);
    (next.steps[0] as unknown as Record<string, unknown>).futureSetting = { on: true };
    next.config.timeout = 50;
    const { steps, config } = diffRulesets(rules(100), next);
    expect(steps[0].changes).toEqual([
      LIMIT_CHANGE,
      { field: 'details', key: 'futureSetting', before: null, after: '{"on":true}' },
    ]);
    expect(config).toEqual([{ field: 'details', key: 'timeout', before: null, after: '50' }]);
  });

  it('names the input field that changed, with its path', () => {
    const schema = (type: 'number' | 'string') => [
      { name: 'order', type: 'object' as const, fields: [{ name: 'amount', type }] },
    ];
    const [before, after] = [rules(), rules()];
    before.config.inputSchema = schema('number');
    after.config.inputSchema = schema('string');
    expect(diffRulesets(before, after).config).toEqual([
      { field: 'inputs', key: 'order.amount', before: 'number', after: 'string' },
    ]);
  });

  describe('with sub-rules', () => {
    const withSubRule = (limit?: number): RuleSet => ({
      ...rules(),
      steps: [Step.subRule({ id: 'sub', name: 'Sub', refName: 'score', nextStepId: '' })],
      ...(limit && { subRules: { score: { entryStep: 'limit', steps: rules(limit).steps } } }),
    });

    it('compares their content', () => {
      const diff = diffRulesets(withSubRule(100), withSubRule(200));
      expect(diff.steps).toEqual([]);
      expect(diff.subRules).toMatchObject([
        { name: 'score', kind: 'modified', steps: [{ id: 'limit', changes: [LIMIT_CHANGE] }] },
      ]);
    });

    it('says so when one side was saved without the content', () => {
      expect(diffRulesets(withSubRule(), withSubRule(200))).toEqual({
        ...NOTHING,
        unknownSubRules: ['score'],
      });
      expect(diffRulesets(withSubRule(), withSubRule())).toEqual(NOTHING);
    });
  });
});
