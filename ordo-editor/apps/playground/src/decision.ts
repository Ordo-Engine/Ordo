import {
  compileTableToSteps,
  conditionToString,
  convertToEngineFormat,
  initWasm,
  RuleExecutor,
  type ExecutionResult,
  type ExecutionOptions,
  type RuleSet,
  type SchemaField,
  type SimpleCondition,
} from '@ordo-engine/editor-core';
import { execute_ruleset } from '@ordo-engine/wasm';
import { copy, quickField, type DocumentData } from './scenarios';
import type { Text } from './locale';

export type Input = Record<string, unknown>;
export interface Run {
  rules: RuleSet;
  input: Input;
  result: ExecutionResult;
}
export interface Comparison {
  current: Run;
  original?: Run;
  time: number;
  mode: ExecutionOptions['mode'];
  fileId: string;
}

export function errorText(e: unknown) {
  return e instanceof Error ? e.message : String(e);
}
export function readPath(input: Input, path: string): unknown {
  let value: unknown = input;
  for (const key of path.replace(/^\$\./, '').split('.')) {
    if (!value || typeof value !== 'object' || !Object.hasOwn(value, key)) return undefined;
    value = (value as Input)[key];
  }
  return value;
}
export function parseInput(text: string, t: Text): Input {
  let value;
  try {
    value = JSON.parse(text);
  } catch {
    throw Error(
      t(
        '输入格式有误，请检查 JSON 的引号和逗号。',
        'Check the quotes and commas in your input JSON.',
        '輸入格式有誤，請檢查 JSON 引號和逗號。'
      )
    );
  }
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw Error(
      t('请用 JSON 对象作为输入。', 'Use a JSON object as input.', '請使用 JSON 物件作為輸入。')
    );
  return value;
}
export function checkInput(input: Input, schema: SchemaField[], t: Text, prefix = '') {
  for (const field of schema) {
    const path = prefix + field.name;
    const value = readPath(input, path);
    if (value == null) {
      if (field.required)
        throw Error(t('请补充必填字段 ', 'Fill in the required field ', '請補齊必填欄位 ') + path);
      continue;
    }
    if (field.type !== 'any' && (Array.isArray(value) ? 'array' : typeof value) !== field.type)
      throw Error(
        path + t(' 类型有误，预期 ', ' must have type ', ' 類型錯誤，應為 ') + field.type
      );
    if (field.fields) checkInput(input, field.fields, t, path + '.');
  }
}
export function compileDocument(doc: DocumentData, t: Text): RuleSet {
  const table = doc.decisionTable;
  if (!table) return doc.ruleset;
  if (
    !table.inputColumns.length ||
    (!table.outputColumns.length && !table.rows.some((r) => r.resultCode))
  )
    throw Error(
      t(
        '请先添加输入列和输出列，再填一条规则。',
        'Add input and output columns, then fill in a row.',
        '請先新增輸入和輸出欄，再填一條規則。'
      )
    );
  if (!table.rows.length)
    throw Error(
      t(
        '请添加一行，填写匹配条件和结果。',
        'Add a row with a condition and an outcome.',
        '請新增一列，填寫條件和結果。'
      )
    );
  if (
    table.rows.some((row) =>
      Object.values(row.outputValues).some((cell) => cell.type === 'range' || cell.type === 'in')
    )
  ) {
    throw Error(
      t(
        '输出列不能使用范围或列表，请改为精确值或表达式。',
        'Use an exact value or expression in output columns, not a range or list.',
        '輸出欄請使用精確值或運算式，不能使用範圍或清單。'
      )
    );
  }
  if (table.hitPolicy !== 'first')
    throw Error(
      t(
        '目前试算只支持“首次匹配”，请切换命中策略。',
        'Choose First match to run this table.',
        '目前試算僅支援「首次符合」，請切換策略。'
      )
    );
  return { ...doc.ruleset, ...compileTableToSteps(table) };
}
export async function runRules(
  rules: RuleSet,
  input: Input,
  t: Text,
  opts: ExecutionOptions = { mode: 'wasm' }
): Promise<Run> {
  const snapshot = copy(rules);
  if (!snapshot.steps.length || !snapshot.steps.some((s) => s.id === snapshot.startStepId))
    throw Error(
      t(
        '请先在表单或流程图中添加步骤并指定起点。',
        'Add a step and choose a start node in Form or Flow.',
        '請先新增步驟，並指定起點。'
      )
    );
  checkInput(input, snapshot.config.inputSchema ?? [], t);
  await initWasm();
  // Invoke the same binding directly for local execution. The shared HTTP
  // executor logs raw input and uploads rules; it is only used on explicit opt-in.
  const result: ExecutionResult =
    opts.mode && opts.mode !== 'wasm'
      ? await new RuleExecutor().execute(snapshot, input, { ...opts, includeTrace: true })
      : JSON.parse(
          await execute_ruleset(
            JSON.stringify(convertToEngineFormat(snapshot)),
            JSON.stringify(input),
            true
          )
        );
  return { rules: snapshot, input, result };
}
export function validateExample(rules: RuleSet, input: Input, sample: string | undefined, t: Text) {
  const field = quickField(rules, sample);
  if (
    field &&
    (typeof field.value !== 'number' || !Number.isFinite(field.value) || field.value < 0)
  )
    throw Error(
      t('请填写不小于 0 的金额门槛。', 'Enter a non-negative limit.', '請填寫不小於 0 的金額門檻。')
    );
  if (sample !== 'refund') return;
  for (const path of ['order.amount', 'order.days_since_delivery', 'customer.refunds_90d']) {
    const v = readPath(input, path);
    if (v == null)
      throw Error(t('请补充必填字段 ', 'Fill in the required field ', '請補齊必填欄位 ') + path);
    if (
      typeof v !== 'number' ||
      !Number.isFinite(v) ||
      v < 0 ||
      (path !== 'order.amount' && !Number.isSafeInteger(v))
    )
      throw Error(
        path +
          t(
            ' 需填写非负数，天数和次数须为整数。',
            ' must be non-negative. Use integers for days and counts.',
            ' 請填非負數，天數和次數須為整數。'
          )
      );
  }
}
export function overlay(run?: Run) {
  const trace = run?.result.trace;
  if (!run || !trace?.steps.length) return null;
  return {
    path: trace.steps.map((s) => s.id),
    steps: trace.steps,
    resultCode: run.result.code,
    resultMessage: run.result.message,
    output: run.result.output,
  };
}
const symbols: Partial<Record<SimpleCondition['operator'], [string, string]>> = {
  gte: ['≥', '<'],
  gt: ['>', '≤'],
  lte: ['≤', '>'],
  lt: ['<', '≥'],
  eq: ['=', '≠'],
  ne: ['≠', '='],
};
function observed(cond: SimpleCondition, input: Input, matched: boolean) {
  const op = symbols[cond.operator];
  if (
    !op ||
    cond.left.type !== 'variable' ||
    !cond.left.path.startsWith('$.') ||
    cond.right.type !== 'literal'
  )
    return '';
  const actual = readPath(input, cond.left.path);
  if (actual == null || typeof actual === 'object' || typeof actual !== typeof cond.right.value)
    return '';
  return [String(actual), op[matched ? 0 : 1], String(cond.right.value)].join(' ');
}
// The recorded edge, never a second evaluator, determines which condition
// fired. If several branches share the same target we cannot infer which one.
export function pathDetails(run: Run, t: Text) {
  const steps = run.result.trace?.steps ?? [];
  return steps.map((frame, i) => {
    const step = run.rules.steps.find((s) => s.id === frame.id);
    const target = frame.next_step ?? steps[i + 1]?.id;
    let expression = '',
      comparison = '',
      branchIndex = -1;
    if (step?.type === 'decision' && target) {
      const matches = step.branches.filter((b) => b.nextStepId === target);
      const fallback = target === step.defaultNextStepId;
      if (fallback && !matches.length) {
        expression = t('默认分支', 'Default branch', '預設分支');
        if (step.branches.length === 1) {
          const c = step.branches[0].condition;
          expression = t('未命中 ', 'Skipped ', '未符合 ') + conditionToString(c);
          if (c.type === 'simple')
            comparison = observed(c, frame.input_snapshot ?? run.input, false);
        }
      } else if (!fallback && matches.length === 1) {
        branchIndex = step.branches.indexOf(matches[0]);
        const c = matches[0].condition;
        expression = conditionToString(c);
        if (c.type === 'simple') comparison = observed(c, frame.input_snapshot ?? run.input, true);
      } else expression = t('进入 ', 'Next ', '進入 ') + target;
    }
    return { frame, expression, comparison, branchIndex };
  });
}
export function decisive(run: Run, t: Text) {
  return pathDetails(run, t)
    .reverse()
    .find((item) => item.expression);
}
