import { describe, expect, it } from 'vitest';
import { deserializeDocument, deserializeRuleSet, serializeRuleSet } from '../index';

describe('requireDefault', () => {
  it.each(['requireDefault', 'require_default'])('survives opening and saving (%s)', (key) => {
    const config = { name: 'fees', version: '1.0.0', [key]: true };

    const flow = deserializeRuleSet(JSON.stringify({ config, startStepId: '', steps: [] }));
    expect(JSON.parse(serializeRuleSet(flow)).config.requireDefault).toBe(true);

    const table = deserializeDocument(
      JSON.stringify({ type: 'decision-table', config, table: { name: 'fees' } })
    );
    expect(table.config.requireDefault).toBe(true);
  });
});
