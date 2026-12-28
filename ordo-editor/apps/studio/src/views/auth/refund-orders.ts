/**
 * The refund orders in the sign-in picture, sorted as the route table in
 * examples/rule-packs/jev-routing sorts requests that clearly ask for a refund.
 */
export interface Order {
  amount: string;
  /** Since delivery. */
  days: number;
  /** In the last 90 days. */
  refunds: number;
}

export type Verdict = 'auto' | 'manual';

export function decide({ amount, days, refunds }: Order): Verdict {
  return refunds < 3 && days <= 30 && Number(amount) <= 200 ? 'auto' : 'manual';
}

export const ORDERS: Order[] = [
  { amount: '129', days: 1, refunds: 0 },
  { amount: '200.01', days: 3, refunds: 0 },
  { amount: '39.90', days: 2, refunds: 0 },
  { amount: '15', days: 31, refunds: 0 },
  { amount: '200', days: 1, refunds: 0 },
  { amount: '20', days: 2, refunds: 3 },
];
