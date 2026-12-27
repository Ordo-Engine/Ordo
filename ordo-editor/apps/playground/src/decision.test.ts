import { describe, it, expect, beforeAll } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { initSync } from '@ordo-engine/wasm';
import {
  compileDocument,
  runRules,
  decisive,
  overlay,
  parseInput,
  validateExample,
} from './decision';
import {
  makeExamples,
  makeRefund,
  makeShipping,
  quickField,
  refundInput,
  copy,
  pretty,
} from './scenarios';
import { useWorkbench } from './composables/useWorkbench';
import {
  readDocument,
  serialize,
  sharePayload,
  fromShare,
  saveCopy,
  savedFiles,
} from './documents';
import { encodeShare, decodeShare } from './utils/share';
const en = (_cn: string, english: string) => english;
beforeAll(() => {
  initSync({ module: readFileSync(resolve('node_modules/.ordo-wasm/ordo_wasm_bg.wasm')) });
});
describe('real browser WASM', () => {
  it.each([
    [100, 129, 1, 0, 'HUMAN_REVIEW', '129 > 100'],
    [200, 129, 1, 0, 'AUTO_REFUND', '129 ≤ 200'],
    [200, 200, 30, 0, 'AUTO_REFUND', '200 ≤ 200'],
    [200, 200.01, 30, 0, 'HUMAN_REVIEW', '200.01 > 200'],
    [200, 15, 31, 0, 'HUMAN_REVIEW', '31 > 30'],
    [200, 15, 31, 3, 'HUMAN_REVIEW', '3 ≥ 3'],
  ] as const)(
    'limit %s for %s on day %s with %s refunds',
    async (limit, amount, days, count, code, condition) => {
      const doc = makeRefund(en);
      quickField(doc.ruleset, 'refund')!.value = limit;
      const run = await runRules(doc.ruleset, refundInput(amount, days, count), en);
      expect(run.result.code).toBe(code);
      expect(decisive(run, en)?.comparison).toBe(condition);
      if (days > 30) expect(overlay(run)?.path).not.toContain('limit');
    }
  );
  it('validates missing or malformed input before displaying results', () => {
    expect(() => parseInput('{', en)).toThrow(/JSON/);
    expect(() => validateExample(makeRefund(en).ruleset, {}, 'refund', en)).toThrow('order.amount');
  });
  it('uses the executed path for VIP and gold orders', async () => {
    const payment = makeExamples(en)[1].ruleset;
    const input = (level: string) => ({ user: { id: 'demo', level }, order: { amount: 12000 } });
    const a = await runRules(payment, input('gold'), en),
      b = await runRules(payment, input('vip'), en);
    expect(overlay(a)?.path.at(-1)).toBe('step_manual_review');
    expect(overlay(b)?.path).toEqual(['step_check_user', 'step_vip_discount', 'step_approve']);
    expect(overlay(b)?.resultCode).toBe('APPROVED');
  });
  it('compiles the active decision table, including edits and empty rows', async () => {
    const shipping = makeShipping(en);
    expect((await runRules(compileDocument(shipping, en), { subtotal: 120 }, en)).result.code).toBe(
      'FREE_SHIPPING'
    );
    shipping.decisionTable!.rows[0].inputValues.subtotal = { type: 'range', min: 150 };
    expect((await runRules(compileDocument(shipping, en), { subtotal: 120 }, en)).result.code).toBe(
      'STANDARD_SHIPPING'
    );
    shipping.decisionTable!.rows[0].outputValues.fee = { type: 'in', values: [1, 2] };
    expect(() => compileDocument(shipping, en)).toThrow('output columns');
    shipping.decisionTable!.rows = [];
    expect(() => compileDocument(shipping, en)).toThrow('row');
  });
  it('runs each shipped example with the real engine', async () => {
    for (const f of makeExamples(en))
      expect(
        (await runRules(compileDocument(f, en), parseInput(f.input, en), en)).result.code
      ).toBeTruthy();
  });
});
describe('workspace consistency', () => {
  it('does not show a run that finishes after a file switch', async () => {
    const api = useWorkbench(en);
    const running = api.execute();
    api.create(true);
    await running;
    expect(api.result.value).toBeUndefined();
    expect(api.canvasTrace.value).toBeNull();
    expect(api.active.value.history).toHaveLength(0);
    await api.execute();
    expect(api.error.value).toContain('columns');
  });
  it('invalidates on editing, undo, redo and input changes, never on coordinate updates', async () => {
    const api = useWorkbench(en);
    await api.execute();
    api.view.value = 'flow';
    const clone = copy(api.active.value.ruleset);
    clone.steps.reverse();
    clone.steps[0].position = { x: 80, y: 40 };
    api.changeRule(clone);
    expect(api.canvasTrace.value?.resultCode).toBe('HUMAN_REVIEW');
    const edit = copy(api.active.value.ruleset);
    quickField(edit, 'refund')!.value = 200;
    api.changeRule(edit);
    expect(api.canvasTrace.value).toBeNull();
    await api.execute();
    expect(api.result.value?.current.result.code).toBe('AUTO_REFUND');
    expect(api.result.value?.original?.result.code).toBe('HUMAN_REVIEW');
    api.travel('undo');
    expect(api.result.value).toBeUndefined();
    expect(quickField(api.active.value.ruleset, 'refund')?.value).toBe(100);
    api.travel('redo');
    await api.execute();
    expect(api.canvasTrace.value?.resultCode).toBe('AUTO_REFUND');
    api.active.value.input = pretty(refundInput(15, 31));
    expect(api.result.value).toBeUndefined();
    await api.execute();
    expect(api.canvasTrace.value?.path.at(-1)).toBe('outside_window');
    expect(api.active.value.history[1].current.result.code).toBe('AUTO_REFUND');
    api.active.value.input = '{}';
    await api.execute();
    expect(api.error.value).toContain('order.amount');
    expect(api.canvasTrace.value).toBeNull();
  });
  it('clears a previous result on any change to a table', async () => {
    const api = useWorkbench(en);
    api.select('shipping');
    await api.execute();
    expect(api.canvasTrace.value?.resultCode).toBe('FREE_SHIPPING');
    const table = copy(api.active.value.decisionTable!);
    table.hitPolicy = 'collect';
    api.changeTable(table);
    expect(api.canvasTrace.value).toBeNull();
    expect(api.compiled.value.issue).toContain('First match');
  });
  it('uses the latest ticket when two runs overlap', async () => {
    const api = useWorkbench(en);
    const pending = api.execute();
    api.active.value.input = pretty(refundInput(15, 1));
    await Promise.all([pending, api.execute()]);
    expect(api.active.value.history.length).toBe(1);
    expect(api.canvasTrace.value?.resultCode).toBe('AUTO_REFUND');
  });
});
describe('files', () => {
  it.each(['json', 'yaml'] as const)(
    'round trips all examples as %s preserving groups and tables',
    (format) => {
      for (const f of makeExamples(en)) {
        const doc = readDocument(serialize(f, format));
        expect(serialize(doc)).toEqual(serialize(f));
      }
    }
  );
  it('reopens v1 fragments as independent files and rejects damaged shares', () => {
    for (const f of makeExamples(en)) {
      const link = '#share=' + encodeShare(sharePayload(f));
      const reopened = fromShare(decodeShare(link)!);
      expect(serialize(reopened)).toBe(serialize(f));
      expect(reopened.id).not.toEqual(f.id);
    }
    expect(decodeShare('#share=invalid')).toBeNull();
    expect(() => readDocument('{"config":{"name":"test"},"steps":[]}')).toThrow();
  });
  it('keeps existing storage and creates separate copies with identical names', () => {
    const entries = new Map([
      ['other', 'keep'],
      ['ordo.playground.saved.v1.bad', '{'],
    ]);
    const store = {
      get length() {
        return entries.size;
      },
      key: (i: number) => Array.from(entries.keys())[i],
      getItem: (key: string) => entries.get(key) ?? null,
      setItem: (key: string, value: string) => entries.set(key, value),
    } as unknown as Storage;
    const f = makeRefund(en);
    saveCopy(store, f, 'a');
    saveCopy(store, f, 'a');
    const loaded = savedFiles(store);
    expect(loaded).toHaveLength(2);
    expect(loaded[0].id).not.toBe(loaded[1].id);
    expect(entries.get('other')).toBe('keep');
    expect(entries.get('ordo.playground.saved.v1.bad')).toBe('{');
  });
});
