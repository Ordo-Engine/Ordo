import { Step, Condition, Expr, type RuleSet, type DecisionTable } from '@ordo-engine/editor-core';
import { legacyExamples } from './examples';
import type { Text } from './locale';

export interface DocumentData {
  ruleset: RuleSet;
  decisionTable?: DecisionTable;
}
export interface Example extends DocumentData {
  id: string;
  name: string;
  input: string;
}
export const pretty = (data: unknown) => JSON.stringify(data, null, 2);
export const copy = <T>(data: T): T => JSON.parse(JSON.stringify(data));

export function exampleName(id: string, t: Text) {
  switch (id) {
    case 'refund':
      return t('退款审核', 'Refund review', '退款審核');
    case 'payment':
      return t('支付验证', 'Payment validation', '付款驗證');
    case 'risk':
      return t('风险评估', 'Risk assessment', '風險評估');
    case 'discount':
      return t('折扣计算', 'Discounts', '折扣計算');
    case 'shipping':
      return t('运费决策表', 'Shipping table', '運費決策表');
    default:
      return id;
  }
}

export function refundInput(amount = 129, days = 1, refunds = 0) {
  return { order: { amount, days_since_delivery: days }, customer: { refunds_90d: refunds } };
}
export function makeRefund(t: Text): Example {
  const review = (id: string, name: string) =>
    Step.terminal({
      id,
      name,
      code: 'HUMAN_REVIEW',
      message: Expr.string(name),
      output: [{ name: 'reason', value: Expr.string(id) }],
    });
  const ruleset: RuleSet = {
    config: {
      name: exampleName('refund', t),
      version: '1.0.0',
      enableTrace: true,
      inputSchema: [
        {
          name: 'order',
          type: 'object',
          required: true,
          fields: [
            { name: 'amount', type: 'number', required: true },
            { name: 'days_since_delivery', type: 'number', required: true },
          ],
        },
        {
          name: 'customer',
          type: 'object',
          required: true,
          fields: [{ name: 'refunds_90d', type: 'number', required: true }],
        },
      ],
    },
    startStepId: 'frequency',
    steps: [
      Step.decision({
        id: 'frequency',
        name: t('检查退款次数', 'Check frequency', '檢查退款次數'),
        branches: [
          Step.branch({
            id: 'repeat',
            condition: Condition.simple(
              Expr.variable('$.customer.refunds_90d'),
              'gte',
              Expr.number(3)
            ),
            nextStepId: 'repeat_refunds',
          }),
        ],
        defaultNextStepId: 'window',
      }),
      Step.decision({
        id: 'window',
        name: t('检查退货期', 'Check return window', '檢查退貨期'),
        branches: [
          Step.branch({
            id: 'late',
            condition: Condition.simple(
              Expr.variable('$.order.days_since_delivery'),
              'gt',
              Expr.number(30)
            ),
            nextStepId: 'outside_window',
          }),
        ],
        defaultNextStepId: 'limit',
      }),
      Step.decision({
        id: 'limit',
        name: t('核对退款金额', 'Check refund amount', '核對退款金額'),
        branches: [
          Step.branch({
            id: 'within_limit',
            condition: Condition.simple(Expr.variable('$.order.amount'), 'lte', Expr.number(100)),
            nextStepId: 'auto_refund',
          }),
        ],
        defaultNextStepId: 'over_limit',
      }),
      review(
        'repeat_refunds',
        t(
          '近期退款次数达到复核门槛',
          'Refund frequency requires review',
          '近期退款次數達到複核門檻'
        )
      ),
      review('outside_window', t('已过退货期', 'Outside the return window', '已過退貨期')),
      review(
        'over_limit',
        t('金额超过自动退款上限', 'Amount above the limit', '金額超過自動退款上限')
      ),
      Step.terminal({
        id: 'auto_refund',
        name: t('自动退款', 'Auto refund', '自動退款'),
        code: 'AUTO_REFUND',
        message: Expr.string(
          t('符合自动退款条件', 'Eligible for an automatic refund', '符合自動退款條件')
        ),
        output: [{ name: 'amount', value: Expr.variable('$.order.amount') }],
      }),
    ],
  };
  return { id: 'refund', name: 'refund.ordo', ruleset, input: pretty(refundInput()) };
}

export function makeShipping(t: Text): Example {
  const name = exampleName('shipping', t);
  const decisionTable: DecisionTable = {
    name,
    hitPolicy: 'first',
    inputColumns: [
      {
        id: 'subtotal',
        fieldPath: '$.subtotal',
        label: t('订单金额', 'Subtotal', '訂單金額'),
        type: 'number',
      },
    ],
    outputColumns: [
      {
        id: 'fee',
        fieldName: 'shipping',
        label: t('运费', 'Shipping fee', '運費'),
        type: 'number',
      },
    ],
    rows: [
      {
        id: 'free',
        priority: 1,
        inputValues: { subtotal: { type: 'range', min: 100, minInclusive: true } },
        outputValues: { fee: { type: 'exact', value: 0 } },
        resultCode: 'FREE_SHIPPING',
        resultMessage: t('达到包邮门槛', 'Free shipping threshold met', '達到免運門檻'),
      },
      {
        id: 'standard',
        priority: 2,
        inputValues: { subtotal: { type: 'any' } },
        outputValues: { fee: { type: 'exact', value: 8 } },
        resultCode: 'STANDARD_SHIPPING',
        resultMessage: t('按标准运费计费', 'Standard shipping applies', '依標準運費計費'),
      },
    ],
  };
  return {
    id: 'shipping',
    name: 'shipping.ordo',
    input: pretty({ subtotal: 120 }),
    decisionTable,
    ruleset: {
      config: {
        name,
        version: '1.0.0',
        inputSchema: [{ name: 'subtotal', type: 'number', required: true }],
      },
      steps: [],
      startStepId: '',
    },
  };
}
export function makeExamples(t: Text): Example[] {
  return [makeRefund(t), ...copy(legacyExamples(t)), makeShipping(t)];
}

// Only offer a shortcut while it still refers to the exact editable condition.
// Free editing, including a changed operator or field, must never be overwritten.
export function quickField(rs: RuleSet, sample: string | undefined) {
  const bound =
    sample === 'refund'
      ? ['limit', '$.order.amount', 'lte']
      : sample === 'payment'
        ? ['step_check_amount', '$.order.amount', 'gt']
        : null;
  if (!bound) return;
  const step = rs.steps.find((s) => s.id === bound[0]);
  if (step?.type !== 'decision') return;
  const cond = step.branches[0]?.condition;
  if (
    cond?.type === 'simple' &&
    cond.operator === bound[2] &&
    cond.left.type === 'variable' &&
    cond.left.path === bound[1] &&
    cond.right.type === 'literal' &&
    cond.right.valueType === 'number'
  )
    return cond.right;
}
