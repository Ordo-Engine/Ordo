/**
 * Decision Table model types
 * 决策表模型类型定义
 */

import type { SchemaField } from './ruleset';
import { generateId } from '../utils';

/** Schema field type alias (mirrors SchemaField['type']) */
export type SchemaFieldType = SchemaField['type'];

/**
 * Hit policy determines how matching rows are handled. Tables are compiled to
 * decision steps, which can only express `first`. The others can still arrive in
 * stored or imported tables.
 */
export type HitPolicy = 'first' | 'all' | 'collect';

/** Whether a table with this hit policy can be compiled and run. */
export function isSupportedHitPolicy(policy: unknown): policy is 'first' {
  return policy === 'first';
}

/** Input column definition — maps a schema field to a table column */
export interface InputColumn {
  id: string;
  /** JSONPath to the input field, e.g. "$.user.level" */
  fieldPath: string;
  /** Human-readable column header */
  label: string;
  type: SchemaFieldType;
}

/** Output column definition — maps a result field to a table column */
export interface OutputColumn {
  id: string;
  /** Name of the output field, e.g. "discount" */
  fieldName: string;
  /** Human-readable column header */
  label: string;
  type: SchemaFieldType;
}

/**
 * Cell value discriminated union.
 *
 * Each cell in the decision table holds one of these value types,
 * representing how the input field should be matched (for input columns)
 * or what value to produce (for output columns).
 */
export type CellValue =
  | { type: 'exact'; value: string | number | boolean }
  | {
      type: 'range';
      min?: number;
      max?: number;
      minInclusive?: boolean;
      maxInclusive?: boolean;
    }
  | { type: 'in'; values: (string | number)[] }
  | { type: 'any' }
  | { type: 'expression'; expr: string };

/** A single row in the decision table */
export interface DecisionTableRow {
  id: string;
  /** Row evaluation order (lower = higher priority) */
  priority: number;
  /** Column ID → cell value for each input column */
  inputValues: Record<string, CellValue>;
  /** Column ID → cell value for each output column */
  outputValues: Record<string, CellValue>;
  /** Terminal result code, e.g. "APPROVED" */
  resultCode?: string;
  /** Terminal result message */
  resultMessage?: string;
}

/** Complete decision table definition */
export interface DecisionTable {
  name: string;
  hitPolicy: HitPolicy;
  inputColumns: InputColumn[];
  outputColumns: OutputColumn[];
  rows: DecisionTableRow[];
}

// ============================================================================
// Factory helpers
// ============================================================================

export const DecisionTable = {
  createRow(priority: number): DecisionTableRow {
    return {
      id: generateId('row'),
      priority,
      inputValues: {},
      outputValues: {},
    };
  },

  createInputColumn(fieldPath: string, label: string, type: SchemaFieldType): InputColumn {
    return { id: generateId('col_in'), fieldPath, label, type };
  },

  createOutputColumn(fieldName: string, label: string, type: SchemaFieldType): OutputColumn {
    return { id: generateId('col_out'), fieldName, label, type };
  },

  anyCell(): CellValue {
    return { type: 'any' };
  },

  emptyTable(name = 'Decision Table'): DecisionTable {
    return {
      name,
      hitPolicy: 'first',
      inputColumns: [],
      outputColumns: [],
      rows: [],
    };
  },
};

/** The decision table a ruleset was authored as, or null for any other ruleset. */
export function decisionTableOf(ruleset: {
  config?: { metadata?: Record<string, unknown> };
}): DecisionTable | null {
  const stored = ruleset.config?.metadata?._table;
  if (typeof stored !== 'string') return null;
  try {
    return JSON.parse(stored);
  } catch {
    return null;
  }
}

/** The hit policy that keeps this ruleset's decision table from running, if any. */
export function unsupportedHitPolicy(
  ruleset: Parameters<typeof decisionTableOf>[0]
): string | null {
  const table = decisionTableOf(ruleset);
  if (!table || isSupportedHitPolicy(table.hitPolicy)) return null;
  return String(table.hitPolicy);
}

/** Convert a value to a column type. Returns it unchanged when it has no equivalent. */
function convertValue<T extends string | number | boolean>(
  value: T,
  type: SchemaFieldType
): T | string | number | boolean {
  const text = String(value).trim();
  if (type === 'string') return String(value);
  if (type === 'number' && typeof value === 'string' && text !== '' && !isNaN(Number(text)))
    return Number(text);
  if (type === 'boolean' && /^(true|false)$/i.test(text)) return text.toLowerCase() === 'true';
  return value;
}

/** Convert a cell after its column was given another type. */
export function convertCell(cell: CellValue, type: SchemaFieldType): CellValue {
  if (cell.type === 'exact') return { ...cell, value: convertValue(cell.value, type) };
  if (cell.type === 'in' && type !== 'boolean')
    return { ...cell, values: cell.values.map((v) => convertValue(v, type) as string | number) };
  return cell;
}

/** False when the cell compares or produces values of another type than its column. */
export function cellMatchesType(cell: CellValue, type: SchemaFieldType): boolean {
  if (type !== 'string' && type !== 'number' && type !== 'boolean') return true;
  if (cell.type === 'exact') return typeof cell.value === type;
  if (cell.type === 'in') return cell.values.every((value) => typeof value === type);
  return cell.type !== 'range' || type === 'number';
}

/** Convert a CellValue to a human-readable display string. */
export function cellValueToString(cell: CellValue): string {
  switch (cell.type) {
    case 'exact':
      return String(cell.value);
    case 'range': {
      const left =
        cell.min !== undefined
          ? `${cell.minInclusive !== false ? '[' : '('}${cell.min}`
          : '(-\u221E';
      const right =
        cell.max !== undefined
          ? `${cell.max}${cell.maxInclusive !== false ? ']' : ')'}`
          : '\u221E)';
      return `${left}, ${right}`;
    }
    case 'in':
      return cell.values.join(', ');
    case 'any':
      return '*';
    case 'expression':
      return cell.expr;
  }
}
