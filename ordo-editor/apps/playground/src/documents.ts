import { parse, stringify } from 'yaml';
import {
  convertFromEngineFormat,
  generateId,
  type DecisionTable,
  type RuleSet,
} from '@ordo-engine/editor-core';
import { copy, type DocumentData } from './scenarios';
import type { SharePayload } from './utils/share';

export interface Draft extends DocumentData {
  id: string;
  name: string;
  input: string;
  sample?: string;
}
export function asDraft(data: DocumentData, name: string, input = '{}'): Draft {
  return { ...data, id: generateId('draft'), name, input };
}

export function serialize(doc: DocumentData, format: 'json' | 'yaml' = 'json') {
  const { ruleset, decisionTable } = doc;
  const data = decisionTable
    ? {
        type: 'decision-table',
        config: ruleset.config,
        metadata: ruleset.metadata,
        table: decisionTable,
      }
    : ruleset;
  return format === 'yaml' ? stringify(data) : JSON.stringify(data, null, 2);
}

export function validateDocument(doc: DocumentData) {
  const { ruleset, decisionTable: table } = doc;
  if (
    !ruleset?.config ||
    typeof ruleset.config.name !== 'string' ||
    typeof ruleset.startStepId !== 'string' ||
    (ruleset.config.inputSchema != null && !Array.isArray(ruleset.config.inputSchema)) ||
    (ruleset.groups != null &&
      (!Array.isArray(ruleset.groups) || ruleset.groups.some((g) => !Array.isArray(g?.stepIds)))) ||
    !Array.isArray(ruleset.steps) ||
    ruleset.steps.some(
      (s) =>
        !s?.id ||
        typeof s.id !== 'string' ||
        !['action', 'terminal', 'decision', 'sub_rule'].includes(s.type) ||
        (s.type === 'decision' &&
          (!Array.isArray(s.branches) || s.branches.some((b) => !b?.condition?.type)))
    )
  )
    throw Error('Invalid Ordo rule structure');
  if (
    table &&
    (!Array.isArray(table.rows) ||
      !Array.isArray(table.inputColumns) ||
      !Array.isArray(table.outputColumns) ||
      [...table.inputColumns, ...table.outputColumns].some((c) => !c?.id) ||
      table.rows.some((r) => !r?.id || !r.inputValues || !r.outputValues))
  )
    throw Error('Invalid decision table');
  return doc;
}
export function readDocument(text: string): DocumentData {
  const source = text.trim().replace(/^\uFEFF/, '');
  const data = source.startsWith('{') ? JSON.parse(source) : parse(source, { maxAliasCount: 0 });
  // The table component's own JSON export contains the bare table.
  if (data?.inputColumns && data?.outputColumns && data?.rows)
    return validateDocument({
      ruleset: { config: { name: data.name ?? 'Table' }, startStepId: '', steps: [] },
      decisionTable: data,
    });
  if (data?.type === 'decision-table') {
    if (!data.table) throw Error('Missing table');
    return validateDocument({
      ruleset: {
        config: data.config ?? { name: data.table.name ?? 'Table' },
        metadata: data.metadata,
        startStepId: '',
        steps: [],
      },
      decisionTable: data.table as DecisionTable,
    });
  }
  const ruleset: RuleSet =
    data?.config?.entry_step && data?.steps && !Array.isArray(data.steps)
      ? convertFromEngineFormat(data)
      : data;
  return validateDocument({ ruleset });
}
export function sharePayload(doc: DocumentData): SharePayload {
  return {
    v: 1,
    name: doc.ruleset.config.name,
    documentType: doc.decisionTable ? 'decision-table' : 'flow',
    ruleset: doc.ruleset,
    decisionTable: doc.decisionTable,
  };
}
export function fromShare(shared: SharePayload): Draft {
  if (
    !['flow', 'decision-table'].includes(shared.documentType) ||
    (shared.documentType === 'decision-table') !== !!shared.decisionTable
  )
    throw Error('Invalid document type');
  return asDraft(
    validateDocument({ ruleset: shared.ruleset, decisionTable: shared.decisionTable }),
    String(shared.name || 'Shared') + '.ordo'
  );
}

// Separate versioned records allow a damaged file to be skipped without
// overwriting older data. Each explicit save creates a new snapshot.
const prefix = 'ordo.playground.saved.v1.';
export function savedFiles(storage: Storage): Draft[] {
  const files: Draft[] = [];
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i);
    if (!key?.startsWith(prefix)) continue;
    try {
      const f = JSON.parse(storage.getItem(key) ?? 'null');
      if (
        !f?.id ||
        key !== prefix + f.id ||
        typeof f.input !== 'string' ||
        typeof f.name !== 'string'
      )
        continue;
      files.push({
        ...validateDocument({ ruleset: f.ruleset, decisionTable: f.decisionTable }),
        id: f.id,
        name: f.name,
        input: f.input,
      });
    } catch {
      continue;
    }
  }
  return files;
}
export function saveCopy(storage: Storage, file: Draft, name: string) {
  const draft = asDraft(
    copy({ ruleset: file.ruleset, decisionTable: file.decisionTable }),
    name,
    file.input
  );
  while (storage.getItem(prefix + draft.id) !== null) draft.id = generateId('draft');
  storage.setItem(prefix + draft.id, JSON.stringify(draft));
  return draft;
}
export function removeSaved(storage: Storage, id: string) {
  storage.removeItem(prefix + id);
}
