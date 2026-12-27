import { computed, ref, shallowRef, watch } from 'vue';
import {
  createEmptyFlowDocument,
  createEmptyTableDocument,
  type RuleSet,
  type DecisionTable,
  type ExecutionOptions,
} from '@ordo-engine/editor-core';
import {
  compileDocument,
  runRules,
  validateExample,
  overlay,
  errorText,
  parseInput,
  type Comparison,
} from '../decision';
import { makeExamples, copy, type DocumentData } from '../scenarios';
import { asDraft, fromShare, savedFiles, saveCopy, removeSaved, type Draft } from '../documents';
import { decodeShare } from '../utils/share';
import type { Text } from '../locale';

export type View = 'trial' | 'form' | 'flow' | 'table' | 'json' | 'debug';
export type Detail = 'result' | 'trace' | 'history';
type Revision = DocumentData;
interface Session extends Draft {
  base: DocumentData;
  initial: string;
  saved: boolean;
  undo: Revision[];
  redo: Revision[];
  history: Comparison[];
}
function session(file: Draft, saved = false): Session {
  const { ruleset, decisionTable } = file;
  return {
    ...file,
    saved,
    base: copy({ ruleset, decisionTable }),
    initial: file.input,
    undo: [],
    redo: [],
    history: [],
  };
}

// Vue Flow emits layout coordinates and visual preferences while mounting.
// They affect export, but do not invalidate the result of an unchanged rule.
export function ruleSignature(rule: RuleSet) {
  const { metadata, ...config } = rule.config;
  const attrs = { ...metadata };
  delete attrs._flowLayoutDirection;
  delete attrs._flowEdgeStyle;
  return JSON.stringify({
    config,
    attrs,
    start: rule.startStepId,
    subRules: rule.subRules,
    steps: [...rule.steps]
      .sort((a, b) => a.id.localeCompare(b.id))
      .map((step) => {
        const data = { ...step };
        delete data.position;
        return data;
      }),
  });
}
export function useWorkbench(t: Text) {
  const examples = makeExamples(t).map((f) => session({ ...f, sample: f.id }));
  const files = ref<Session[]>(examples);
  const fileId = ref(examples[0].id);
  const active = computed(() => files.value.find((f) => f.id === fileId.value)!);
  const view = ref<View>('trial');
  const detail = ref<Detail>('result');
  const error = ref('');
  const toast = ref('');
  const busy = ref(false);
  const result = shallowRef<Comparison>();
  const drawer = ref(true);
  const canvasTrace = computed(() => overlay(result.value?.current));
  const compiled = computed(() => {
    try {
      return { rules: compileDocument(active.value, t), issue: '' };
    } catch (e) {
      return { rules: undefined, issue: errorText(e) };
    }
  });
  const changed = computed(
    () => active.value.undo.length > 0 || active.value.input !== active.value.initial
  );

  let revision = 0;
  function invalidate() {
    revision++;
    result.value = undefined;
    busy.value = false;
    error.value = '';
    detail.value = 'result';
  }
  watch(
    [
      fileId,
      () => active.value.input,
      () => ruleSignature(active.value.ruleset),
      () => active.value.decisionTable,
    ],
    invalidate,
    { flush: 'sync' }
  );

  function select(id: string) {
    if (!files.value.some((f) => f.id === id)) return;
    fileId.value = id;
    try {
      if (active.value.saved) sessionStorage.setItem('ordo.playground.last', id);
      else sessionStorage.removeItem('ordo.playground.last');
    } catch {
      /* The editor works without session storage. */
    }
    invalidate();
    drawer.value = true;
    const f = active.value;
    view.value = f.decisionTable ? 'table' : f.sample ? 'trial' : 'form';
    if (f.sample && !changed.value) void execute();
  }
  function open(file: Draft, saved = false) {
    files.value.push(session(file, saved));
    select(file.id);
  }
  function create(table = false) {
    const name = table ? t('新决策表', 'New table', '新決策表') : t('新规则', 'New rule', '新規則');
    const ruleset = createEmptyFlowDocument(name);
    open(
      asDraft(
        { ruleset, decisionTable: table ? createEmptyTableDocument(name).table : undefined },
        name + '.ordo'
      )
    );
  }
  function save(name: string) {
    const f = saveCopy(localStorage, active.value, name);
    open(f, true);
  }
  function close(id: string) {
    const f = files.value.find((item) => item.id === id);
    if (!f || f.sample) return;
    if (f.saved) removeSaved(localStorage, id);
    if (id === fileId.value) select(examples[0].id);
    files.value = files.value.filter((item) => item.id !== id);
  }
  function restoreLink() {
    if (!location.hash.startsWith('#share=')) return false;
    try {
      const payload = decodeShare(location.hash);
      if (!payload) throw Error();
      open(fromShare(payload));
      history.replaceState(null, '', location.pathname + location.search);
      return true;
    } catch {
      toast.value = t(
        '分享链接无效，请重新复制完整链接。',
        'Invalid link. Copy the complete URL again.',
        '分享連結無效，請重新複製完整連結。'
      );
      return false;
    }
  }
  // Translate only unmodified labels of bundled examples. Never replace
  // a user's own text, imported files, input, or condition values.
  function localize() {
    const rerun = active.value.sample && result.value?.mode === 'wasm';
    for (const next of makeExamples(t)) {
      const file = files.value.find((f) => f.sample === next.id);
      if (!file) continue;
      const prior = file.base;
      function labels(doc: DocumentData) {
        if (doc.ruleset.config.name === prior.ruleset.config.name)
          doc.ruleset.config.name = next.ruleset.config.name;
        for (const step of doc.ruleset.steps) {
          const a = prior.ruleset.steps.find((s) => s.id === step.id);
          const b = next.ruleset.steps.find((s) => s.id === step.id);
          if (!a || !b) continue;
          if (step.name === a.name) step.name = b.name;
          if (
            step.type === 'terminal' &&
            a.type === 'terminal' &&
            b.type === 'terminal' &&
            JSON.stringify(step.message) === JSON.stringify(a.message)
          )
            step.message = b.message;
          if (step.type === 'decision' && a.type === 'decision' && b.type === 'decision') {
            for (const branch of step.branches) {
              const prev = a.branches.find((c) => c.id === branch.id),
                updated = b.branches.find((c) => c.id === branch.id);
              if (prev && updated && branch.label === prev.label) branch.label = updated.label;
            }
          }
        }
        for (const group of doc.ruleset.groups ?? []) {
          const a = prior.ruleset.groups?.find((g) => g.id === group.id),
            b = next.ruleset.groups?.find((g) => g.id === group.id);
          if (a && b && group.name === a.name) group.name = b.name;
        }
        if (doc.decisionTable && next.decisionTable && prior.decisionTable) {
          const table = doc.decisionTable;
          const previous = prior.decisionTable;
          const updated = next.decisionTable;
          if (table.name === previous.name) table.name = updated.name;
          for (const col of [...table.inputColumns, ...table.outputColumns]) {
            const a = [...previous.inputColumns, ...previous.outputColumns].find(
              (c) => c.id === col.id
            );
            const b = [...updated.inputColumns, ...updated.outputColumns].find(
              (c) => c.id === col.id
            );
            if (a && b && a.label === col.label) col.label = b.label;
          }
          for (const row of table.rows) {
            const a = previous.rows.find((r) => r.id === row.id),
              b = updated.rows.find((r) => r.id === row.id);
            if (a && b && a.resultMessage === row.resultMessage)
              row.resultMessage = b.resultMessage;
          }
        }
      }
      labels(file);
      file.undo.forEach(labels);
      file.redo.forEach(labels);
      file.base = copy({ ruleset: next.ruleset, decisionTable: next.decisionTable });
    }
    if (rerun) void execute();
  }
  function start() {
    let last: string | null = null;
    try {
      for (const f of savedFiles(localStorage)) files.value.push(session(f, true));
      last = sessionStorage.getItem('ordo.playground.last');
    } catch {
      /* An unavailable storage area must not disable the sandbox. */
    }
    if (!restoreLink())
      select(files.value.find((f) => f.saved && f.id === last)?.id ?? examples[0].id);
  }
  function snapshot(): Revision {
    return copy({ ruleset: active.value.ruleset, decisionTable: active.value.decisionTable });
  }
  function apply(next: Revision) {
    const f = active.value;
    f.ruleset = next.ruleset;
    f.decisionTable = next.decisionTable;
  }
  function edit(next: Revision) {
    const f = active.value,
      prev = snapshot();
    if (JSON.stringify(prev) === JSON.stringify(next)) return;
    f.undo.push(prev);
    if (f.undo.length > 80) f.undo.shift();
    f.redo = [];
    apply(next);
  }
  function changeRule(next: RuleSet) {
    if (active.value.decisionTable) return;
    if (view.value === 'flow' && ruleSignature(next) === ruleSignature(active.value.ruleset)) {
      active.value.ruleset = next;
      return;
    }
    edit({ ruleset: next });
  }
  function changeTable(next: DecisionTable) {
    edit({ ruleset: active.value.ruleset, decisionTable: next });
  }
  function travel(direction: 'undo' | 'redo') {
    const f = active.value,
      previous = f[direction].pop();
    if (!previous) return;
    f[direction === 'undo' ? 'redo' : 'undo'].push(snapshot());
    apply(previous);
  }
  function reset() {
    const f = active.value;
    f.input = f.initial;
    apply(copy(f.base));
    f.undo = [];
    f.redo = [];
    invalidate();
    if (f.sample || f.saved) void execute();
  }
  async function execute(opts: ExecutionOptions = { mode: 'wasm' }) {
    invalidate();
    const ticket = revision;
    const f = active.value;
    busy.value = true;
    try {
      const { rules, issue } = compiled.value;
      if (!rules) throw Error(issue);
      const input = parseInput(f.input, t);
      validateExample(rules, input, f.sample, t);
      const current = await runRules(rules, input, t, opts);
      if (ticket !== revision) return;
      const original =
        f.sample && opts.mode === 'wasm'
          ? await runRules(compileDocument(f.base, t), input, t)
          : undefined;
      if (ticket !== revision) return;
      const entry = { original, current, time: Date.now(), fileId: f.id, mode: opts.mode };
      result.value = entry;
      f.history.unshift(entry);
      if (f.history.length > 20) f.history.pop();
    } catch (e) {
      if (ticket === revision) error.value = errorText(e);
    } finally {
      if (ticket === revision) busy.value = false;
    }
  }
  return {
    files,
    active,
    localize,
    view,
    detail,
    drawer,
    error,
    toast,
    busy,
    result,
    compiled,
    canvasTrace,
    changed,
    start,
    restoreLink,
    select,
    open,
    create,
    save,
    close,
    edit,
    changeRule,
    changeTable,
    travel,
    reset,
    execute,
  };
}
