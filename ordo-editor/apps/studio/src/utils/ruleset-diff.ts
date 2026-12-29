import {
  conditionToString,
  exprToString,
  type Expr,
  type RuleSet,
  type SchemaField,
  type Step,
} from '@ordo-engine/editor-core';
import type { ReleaseConcept } from '@/api/types';

/**
 * Field-level comparison of two rulesets, for people who approve a change.
 * Canvas positions and other editor-only data are ignored. A difference that has
 * no field of its own is listed under `details`, never dropped.
 */

export type DiffField =
  | 'name'
  | 'description'
  | 'start'
  | 'condition'
  | 'target'
  | 'otherwise'
  | 'order'
  | 'assignment'
  | 'code'
  | 'message'
  | 'output'
  | 'reference'
  | 'binding'
  | 'mapping'
  | 'tags'
  | 'group'
  | 'expression'
  | 'details'
  | 'inputs'
  | 'outputs';

export interface FieldChange {
  field: DiffField;
  /** Branch number, variable or setting the change belongs to. */
  key?: string;
  before: string | null;
  after: string | null;
}

export type ChangeKind = 'added' | 'removed' | 'modified';

export interface StepChange {
  id: string;
  name: string;
  type: Step['type'];
  kind: ChangeKind;
  changes: FieldChange[];
}

export interface GraphDiff {
  steps: StepChange[];
  config: FieldChange[];
}

export interface RulesetDiff extends GraphDiff {
  subRules: Array<GraphDiff & { name: string; kind: ChangeKind }>;
  /** Used on both sides, but only one of them holds the content to compare. */
  unknownSubRules: string[];
}

export interface ConceptChange {
  name: string;
  /** Absent when there is nothing to compare with. */
  kind?: ChangeKind;
  before: string | null;
  after: string | null;
  /** Other concepts of the rule that are computed from this one. */
  usedBy: string[];
}

interface Graph {
  start: string;
  steps: Step[];
  inputs?: SchemaField[];
  outputs?: SchemaField[];
}

type Values = Map<string, string | null>;

const text = (value: unknown): string | null =>
  value === null || value === undefined || value === '' ? null : String(value);

function expr(value: Expr | string | undefined | null): string | null {
  if (value === null || value === undefined) return null;
  return typeof value === 'string' ? value : exprToString(value);
}

/** The same text for the same content, whatever the key order and empty values. */
function stable(value: unknown): string | null {
  const isEmpty = (v: unknown) =>
    v === null ||
    v === undefined ||
    v === '' ||
    (typeof v === 'object' && Object.keys(v as object).length === 0);
  const clean = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(clean);
    if (!v || typeof v !== 'object') return v;
    return Object.fromEntries(
      Object.entries(v)
        .map(([key, item]) => [key, clean(item)] as const)
        .filter(([, item]) => !isEmpty(item))
        .sort(([a], [b]) => (a < b ? -1 : 1))
    );
  };
  const cleaned = clean(value);
  if (isEmpty(cleaned)) return null;
  return typeof cleaned === 'string' ? cleaned : JSON.stringify(cleaned);
}

/** What `source` holds besides the `known` keys, one entry per key. */
function remaining(source: object, known: string[]): Values {
  return new Map(
    Object.entries(source)
      .filter(([key]) => !known.includes(key))
      .map(([key, value]) => [key, stable(value)])
  );
}

function pairs(before: Values, after: Values, field: DiffField): FieldChange[] {
  return [...new Set([...before.keys(), ...after.keys()])]
    .filter((key) => (before.get(key) ?? null) !== (after.get(key) ?? null))
    .map((key) => ({
      field,
      key,
      before: before.get(key) ?? null,
      after: after.get(key) ?? null,
    }));
}

const STEP_KEYS = ['id', 'name', 'description', 'type', 'position', 'systemGenerated'];
const TYPE_KEYS: Record<Step['type'], string[]> = {
  decision: ['branches', 'defaultNextStepId'],
  action: ['assignments', 'nextStepId'],
  terminal: ['code', 'message', 'output'],
  sub_rule: ['refName', 'bindings', 'outputs', 'nextStepId'],
};

const FIELD_ORDER: DiffField[] = [
  'name',
  'description',
  'reference',
  'condition',
  'order',
  'otherwise',
  'assignment',
  'binding',
  'mapping',
  'code',
  'message',
  'output',
  'target',
  'details',
];

/** What a step says, field by field. An absent step has no fields. */
function describe(step: Step | undefined, names: Map<string, string>) {
  const single = new Map<DiffField, string | null>();
  const keyed = new Map<DiffField, Values>();
  if (!step) return { single, keyed };
  const target = (id: string | undefined) => (id ? names.get(id) ?? id : null);

  single.set('name', text(step.name));
  single.set('description', text(step.description));
  if (step.type === 'decision') {
    keyed.set(
      'condition',
      new Map(step.branches.map((b) => [b.id, text(conditionToString(b.condition))]))
    );
    keyed.set('target', new Map(step.branches.map((b) => [b.id, target(b.nextStepId)])));
    single.set('otherwise', target(step.defaultNextStepId));
  } else if (step.type === 'action') {
    keyed.set('assignment', new Map((step.assignments ?? []).map((a) => [a.name, expr(a.value)])));
    single.set('target', target(step.nextStepId));
  } else if (step.type === 'terminal') {
    single.set('code', text(step.code));
    single.set('message', expr(step.message));
    keyed.set('output', new Map((step.output ?? []).map((o) => [o.name, expr(o.value)])));
  } else {
    single.set('reference', text(step.refName));
    single.set('target', target(step.nextStepId));
    keyed.set('binding', new Map((step.bindings ?? []).map((b) => [b.field, expr(b.expr)])));
    keyed.set('mapping', new Map((step.outputs ?? []).map((o) => [o.parentVar, text(o.childVar)])));
  }
  keyed.set('details', remaining(step, [...STEP_KEYS, ...(TYPE_KEYS[step.type] ?? [])]));
  return { single, keyed };
}

function compareStep(
  before: Step | undefined,
  after: Step | undefined,
  oldNames: Map<string, string>,
  newNames: Map<string, string>
): FieldChange[] {
  const a = describe(before, oldNames);
  const b = describe(after, newNames);
  const changes: FieldChange[] = [];

  for (const field of new Set([...a.single.keys(), ...b.single.keys()])) {
    const from = a.single.get(field) ?? null;
    const to = b.single.get(field) ?? null;
    // Added and removed steps already show their name in the heading.
    if (from !== to && !(field === 'name' && (!before || !after))) {
      changes.push({ field, before: from, after: to });
    }
  }
  for (const field of new Set([...a.keyed.keys(), ...b.keyed.keys()])) {
    changes.push(...pairs(a.keyed.get(field) ?? new Map(), b.keyed.get(field) ?? new Map(), field));
  }

  // Branches are tried in order, so moving one can change the decision.
  const branchIds = (step?: Step) =>
    step?.type === 'decision' ? step.branches.map((x) => x.id) : [];
  const oldIds = branchIds(before);
  const newIds = branchIds(after);
  const kept = (ids: string[], other: string[]) => ids.filter((id) => other.includes(id));
  if (kept(oldIds, newIds).join() !== kept(newIds, oldIds).join()) {
    const order = (step?: Step) =>
      step?.type === 'decision'
        ? step.branches.map((x) => conditionToString(x.condition)).join('  ›  ')
        : null;
    changes.push({ field: 'order', before: order(before), after: order(after) });
  }

  // In reading order: each branch with where it goes, then what happens otherwise.
  const position = (id: string) => (newIds.includes(id) ? newIds : oldIds).indexOf(id);
  const rank = ({ field, key }: FieldChange) => {
    const branch = key !== undefined && (field === 'condition' || field === 'target');
    return branch ? FIELD_ORDER.indexOf('condition') : FIELD_ORDER.indexOf(field);
  };
  return changes
    .map((change) => ({ change, rank: rank(change), branch: position(change.key ?? '') }))
    .sort((x, y) => x.rank - y.rank || x.branch - y.branch)
    .map(({ change, branch }) => (branch >= 0 ? { ...change, key: `#${branch + 1}` } : change));
}

/** One line per field, nested fields by their full name. */
function schemaFields(fields: SchemaField[] | undefined | null, prefix = ''): Values {
  const result: Values = new Map();
  for (const field of fields ?? []) {
    const { name, fields: nested, ...rest } = field as SchemaField & { fields?: SchemaField[] };
    const path = prefix + name;
    const { type, required, ...other } = rest as Record<string, unknown>;
    result.set(path, [type, required && 'required', stable(other)].filter(Boolean).join(', '));
    for (const [key, value] of schemaFields(nested, `${path}.`)) result.set(key, value);
  }
  return result;
}

function diffGraphs(before: Graph | null, after: Graph | null): GraphDiff {
  const oldSteps = new Map((before?.steps ?? []).map((s) => [s.id, s]));
  const newSteps = new Map((after?.steps ?? []).map((s) => [s.id, s]));
  const names = (map: Map<string, Step>) => new Map([...map].map(([id, s]) => [id, s.name || id]));
  const oldNames = names(oldSteps);
  const newNames = names(newSteps);

  const steps: StepChange[] = [];
  for (const id of new Set([...newSteps.keys(), ...oldSteps.keys()])) {
    const a = oldSteps.get(id);
    const b = newSteps.get(id);
    const step = (b ?? a)!;
    const kind = !a ? 'added' : !b ? 'removed' : 'modified';
    const changes = compareStep(a, b, oldNames, newNames);
    if (kind === 'modified' && !changes.length) continue;
    steps.push({ id, name: step.name || id, type: step.type, kind, changes });
  }

  const config: FieldChange[] = [];
  if (before && after) {
    const from = oldNames.get(before.start) ?? null;
    const to = newNames.get(after.start) ?? null;
    if (from !== to || before.start !== after.start) {
      config.push({ field: 'start', before: from, after: to });
    }
    config.push(
      ...pairs(schemaFields(before.inputs), schemaFields(after.inputs), 'inputs'),
      ...pairs(schemaFields(before.outputs), schemaFields(after.outputs), 'outputs')
    );
  }
  return { steps, config };
}

const CONFIG_KEYS = [
  'name',
  'version',
  'description',
  'tags',
  'inputSchema',
  'outputSchema',
  'metadata',
];

function settings(ruleset: RuleSet) {
  const { config } = ruleset;
  const names = new Map(ruleset.steps.map((s) => [s.id, s.name || s.id]));
  const metadata = Object.entries(config.metadata ?? {})
    // The editor keeps its own notes, such as the layout direction, under `_`.
    .filter(([key]) => !key.startsWith('_'))
    .map(([key, value]) => [key, stable(value)] as const);
  return {
    single: new Map<DiffField, string | null>([
      ['description', text(config.description)],
      ['tags', text((config.tags ?? []).join(', '))],
    ]),
    details: new Map([...remaining(config, CONFIG_KEYS), ...metadata]),
    groups: new Map(
      (ruleset.groups ?? []).map((g) => [
        g.id,
        [g.name, g.stepIds.map((id) => names.get(id) ?? id).join(', ')].filter(Boolean).join(': '),
      ])
    ),
  };
}

const graphOf = (ruleset: RuleSet): Graph => ({
  start: ruleset.startStepId,
  steps: ruleset.steps,
  inputs: ruleset.config.inputSchema,
  outputs: ruleset.config.outputSchema,
});

function subGraph(ruleset: RuleSet | null, name: string): Graph | null {
  const graph = ruleset?.subRules?.[name];
  if (!graph) return null;
  return {
    start: graph.entryStep,
    steps: graph.steps ?? [],
    inputs: graph.inputSchema,
    outputs: graph.outputSchema,
  };
}

/** A null `before` is a first release: everything is new. */
export function diffRulesets(before: RuleSet | null, after: RuleSet): RulesetDiff {
  const main = diffGraphs(before && graphOf(before), graphOf(after));

  if (before) {
    const a = settings(before);
    const b = settings(after);
    for (const [field, from] of a.single) {
      const to = b.single.get(field) ?? null;
      if (from !== to) main.config.push({ field, before: from, after: to });
    }
    main.config.push(
      ...pairs(a.groups, b.groups, 'group').map((change) => ({ ...change, key: undefined })),
      ...pairs(a.details, b.details, 'details')
    );
  }

  // Released rulesets carry the content of their sub-rules. Drafts only name them.
  const uses = (ruleset: RuleSet | null) => ruleset?.steps.some((s) => s.type === 'sub_rule');
  const subRules: RulesetDiff['subRules'] = [];
  const unknownSubRules: string[] = [];
  const names = new Set([
    ...Object.keys(after.subRules ?? {}),
    ...Object.keys(before?.subRules ?? {}),
  ]);
  for (const name of names) {
    const a = subGraph(before, name);
    const b = subGraph(after, name);
    const lacking = !a ? before : !b ? after : null;
    if (lacking && uses(lacking) && !Object.keys(lacking.subRules ?? {}).length) {
      unknownSubRules.push(name);
      continue;
    }
    const diff = diffGraphs(a, b);
    if (a && b && !diff.steps.length && !diff.config.length) continue;
    subRules.push({ name, kind: !a ? 'added' : !b ? 'removed' : 'modified', ...diff });
  }
  return { ...main, subRules, unknownSubRules };
}

const mentions = (concept: ReleaseConcept, name: string) =>
  concept.dependencies?.includes(name) ||
  (concept.expression.match(/[\w.$]+/g) ?? []).some((word) => word.replace(/^\$\.?/, '') === name);

/** Null `before` means unknown: the concepts are listed without saying what changed. */
export function diffConcepts(
  before: ReleaseConcept[] | null,
  after: ReleaseConcept[]
): ConceptChange[] {
  const expression = (list: ReleaseConcept[], name: string) =>
    list.find((concept) => concept.name === name)?.expression ?? null;
  const names = new Set([...after, ...(before ?? [])].map((concept) => concept.name));
  return [...names]
    .map((name): ConceptChange => {
      const from = expression(before ?? [], name);
      const to = expression(after, name);
      const kind = from === null ? 'added' : to === null ? 'removed' : 'modified';
      const users = to === null ? before ?? [] : after;
      return {
        name,
        ...(before && { kind }),
        before: from,
        after: to,
        usedBy: users.filter((c) => c.name !== name && mentions(c, name)).map((c) => c.name),
      };
    })
    .filter((change) => !before || change.before !== change.after);
}
