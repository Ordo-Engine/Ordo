import { describe, it, expect } from 'vitest';
import {
  DecisionTable,
  cellMatchesType,
  convertCell,
  decisionTableOf,
  isSupportedHitPolicy,
  unsupportedHitPolicy,
} from '../decision-table';
import { compileTableToSteps, decompileStepsToTable } from '../decision-table-compiler';
import type { CellValue } from '../decision-table';
import type { DecisionStep } from '../step';

function tableWith(cell: CellValue): DecisionTable {
  const amount = DecisionTable.createInputColumn('$.order.amount', 'Amount', 'number');
  const fee = DecisionTable.createOutputColumn('fee', 'Fee', 'number');
  const row = DecisionTable.createRow(1);
  row.inputValues[amount.id] = cell;
  row.outputValues[fee.id] = { type: 'exact', value: 5 };
  row.resultCode = 'PAID';
  return {
    ...DecisionTable.emptyTable('Shipping'),
    inputColumns: [amount],
    outputColumns: [fee],
    rows: [row],
  };
}

describe('hit policy', () => {
  it('only supports first match', () => {
    expect(isSupportedHitPolicy('first')).toBe(true);
    for (const policy of ['all', 'collect', 'unique', undefined])
      expect(isSupportedHitPolicy(policy)).toBe(false);
  });

  it('finds an unsupported policy in the table stored with a ruleset', () => {
    const stored = (table: unknown) => ({
      config: { metadata: { _table: JSON.stringify(table) } },
    });
    const table = tableWith({ type: 'any' });
    expect(unsupportedHitPolicy(stored(table))).toBeNull();
    expect(unsupportedHitPolicy(stored({ ...table, hitPolicy: 'collect' }))).toBe('collect');
    expect(unsupportedHitPolicy({ config: {} })).toBeNull();
    expect(unsupportedHitPolicy({ config: { metadata: { _table: 'not json' } } })).toBeNull();
    expect(decisionTableOf(stored(table))).toEqual(table);
  });
});

describe('column types', () => {
  it('converts the values that have an equivalent and keeps the rest', () => {
    const exact = (value: string | number | boolean): CellValue => ({ type: 'exact', value });
    expect(convertCell(exact('100'), 'number')).toEqual(exact(100));
    expect(convertCell(exact(' 1.5 '), 'number')).toEqual(exact(1.5));
    expect(convertCell(exact(100), 'string')).toEqual(exact('100'));
    expect(convertCell(exact('TRUE'), 'boolean')).toEqual(exact(true));
    expect(convertCell({ type: 'in', values: ['1', '2'] }, 'number')).toEqual({
      type: 'in',
      values: [1, 2],
    });
    for (const cell of [exact('gold'), exact(''), { type: 'any' } as CellValue])
      expect(convertCell(cell, 'number')).toEqual(cell);
    expect(convertCell(exact('yes'), 'boolean')).toEqual(exact('yes'));
  });

  it('points out values that can never match the column', () => {
    expect(cellMatchesType({ type: 'exact', value: '100' }, 'number')).toBe(false);
    expect(cellMatchesType({ type: 'exact', value: 100 }, 'number')).toBe(true);
    expect(cellMatchesType({ type: 'in', values: [1, 'a'] }, 'number')).toBe(false);
    expect(cellMatchesType({ type: 'range', min: 1 }, 'string')).toBe(false);
    expect(cellMatchesType({ type: 'any' }, 'number')).toBe(true);
    expect(cellMatchesType({ type: 'exact', value: 'a' }, 'any')).toBe(true);
  });

  it('compiles numbers as numbers', () => {
    const { steps } = compileTableToSteps(tableWith({ type: 'exact', value: 100 }));
    expect((steps[0] as DecisionStep).branches[0].condition).toMatchObject({
      operator: 'eq',
      right: { type: 'literal', value: 100 },
    });
    expect(steps[1]).toMatchObject({ output: [{ name: 'fee', value: { value: 5 } }] });
  });

  it('keeps text that looks like a number as text when a ruleset is reopened', () => {
    const { steps, startStepId } = compileTableToSteps(tableWith({ type: 'exact', value: '100' }));
    const table = decompileStepsToTable(steps, startStepId)!;
    expect(table.inputColumns[0].type).toBe('string');
    expect(table.rows[0].inputValues[table.inputColumns[0].id]).toEqual({
      type: 'exact',
      value: '100',
    });
  });
});
