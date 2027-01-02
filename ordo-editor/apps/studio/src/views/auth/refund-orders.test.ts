import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { decide, ORDERS, type Order } from './refund-orders';

const pack = new URL(
  '../../../../../../examples/rule-packs/jev-routing/rulesets/refund-routing.ordo',
  import.meta.url
);

/** The `route` table: `| input | … => output | … |`, the first line is the header. */
const [header, ...rows] = readFileSync(pack, 'utf8')
  .split(/^table route /m)[1]
  .split(/^}/m)[0]
  .split('\n')
  .filter((line) => line.trim().startsWith('|'))
  .map((line) => {
    const cells = (side: string) => side.split('|').map((cell) => cell.trim().replaceAll('"', ''));
    const [input, output] = line.trim().slice(1, -1).split('=>');
    return { when: cells(input), then: cells(output) };
  });

function matches(cell: string, value: string | number) {
  const [, op, limit] = /^(>=|<=|>|<)? ?(.+)$/.exec(cell)!;
  if (op === '>=') return Number(value) >= Number(limit);
  if (op === '<=') return Number(value) <= Number(limit);
  if (op === '>') return Number(value) > Number(limit);
  if (op === '<') return Number(value) < Number(limit);
  return cell === '-' || cell === String(value);
}

/** What the rule pack itself says about a request that clearly asks for a refund. */
function packDecides({ amount, days, refunds }: Order): string {
  const input = ['refund', 0.97, amount, days, refunds];
  const row = rows.find(
    ({ when }) => when[0] === 'else' || when.every((cell, i) => matches(cell, input[i]))
  );
  return row!.then[0];
}

it('sorts orders as the rule pack does', () => {
  expect(header.when.slice(2)).toEqual([
    'order.amount',
    'order.days_since_delivery',
    'customer.refunds_90d',
  ]);
  const edges = ['0', '199.99', '200', '200.01'].flatMap((amount) =>
    [0, 30, 31].flatMap((days) => [0, 2, 3].map((refunds) => ({ amount, days, refunds })))
  );
  for (const order of [...ORDERS, ...edges]) {
    expect([order, decide(order)]).toEqual([
      order,
      packDecides(order) === 'AUTO_REFUND' ? 'auto' : 'manual',
    ]);
  }
});
