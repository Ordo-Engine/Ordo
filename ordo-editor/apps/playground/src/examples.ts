import type { Text } from './locale';
import { Step, Expr, Condition, type RuleSet, type SchemaField } from '@ordo-engine/editor-core';
// Sample input data for each ruleset
const sampleInputData: Record<string, string> = {
  file_1: JSON.stringify(
    {
      user: {
        id: 'user_001',
        age: 28,
        level: 'gold',
        balance: 5000,
        registeredDays: 365,
      },
      order: {
        amount: 500,
        type: 'purchase',
        channel: 'web',
        itemCount: 3,
      },
      context: {
        ip: '192.168.1.1',
        device: 'desktop',
        time: new Date().toISOString(),
      },
    },
    null,
    2
  ),
  file_2: JSON.stringify(
    {
      transaction: {
        amount: 15000,
        currency: 'USD',
        type: 'transfer',
        merchantId: 'merchant_001',
      },
      user: {
        id: 'user_002',
        riskScore: 35,
        verifiedLevel: 2,
        failedAttempts: 0,
      },
      device: {
        fingerprint: 'fp_abc123',
        isNewDevice: false,
        location: 'New York, US',
      },
    },
    null,
    2
  ),
  file_3: JSON.stringify(
    {
      customer: {
        id: 'cust_001',
        tier: 'gold',
        totalPurchases: 15000,
        isNewCustomer: false,
      },
      cart: {
        subtotal: 650,
        itemCount: 5,
        categories: ['electronics', 'clothing'],
        hasCoupon: false,
      },
      promotion: {
        campaignId: 'summer_sale_2024',
        isHoliday: true,
      },
    },
    null,
    2
  ),
};

// Sample schemas for different rule types
const paymentSchema: SchemaField[] = [
  {
    name: 'user',
    type: 'object',
    description: 'User information',
    fields: [
      { name: 'id', type: 'string', required: true, description: 'User ID' },
      { name: 'age', type: 'number', description: 'User age' },
      { name: 'level', type: 'string', description: 'VIP level (normal/silver/gold/vip)' },
      { name: 'balance', type: 'number', description: 'Account balance' },
      { name: 'registeredDays', type: 'number', description: 'Days since registration' },
    ],
  },
  {
    name: 'order',
    type: 'object',
    description: 'Order information',
    fields: [
      { name: 'amount', type: 'number', required: true, description: 'Order amount' },
      { name: 'type', type: 'string', description: 'Order type' },
      { name: 'channel', type: 'string', description: 'Payment channel' },
      { name: 'itemCount', type: 'number', description: 'Number of items' },
    ],
  },
  {
    name: 'context',
    type: 'object',
    description: 'Request context',
    fields: [
      { name: 'ip', type: 'string', description: 'Client IP' },
      { name: 'device', type: 'string', description: 'Device type' },
      { name: 'time', type: 'string', description: 'Request time' },
    ],
  },
];

const riskSchema: SchemaField[] = [
  {
    name: 'transaction',
    type: 'object',
    description: 'Transaction data',
    fields: [
      { name: 'amount', type: 'number', required: true, description: 'Transaction amount' },
      { name: 'currency', type: 'string', description: 'Currency code' },
      { name: 'type', type: 'string', description: 'Transaction type' },
      { name: 'merchantId', type: 'string', description: 'Merchant ID' },
    ],
  },
  {
    name: 'user',
    type: 'object',
    description: 'User profile',
    fields: [
      { name: 'id', type: 'string', required: true, description: 'User ID' },
      { name: 'riskScore', type: 'number', description: 'Historical risk score (0-100)' },
      { name: 'verifiedLevel', type: 'number', description: 'KYC verification level' },
      { name: 'failedAttempts', type: 'number', description: 'Recent failed attempts' },
    ],
  },
  {
    name: 'device',
    type: 'object',
    description: 'Device info',
    fields: [
      { name: 'fingerprint', type: 'string', description: 'Device fingerprint' },
      { name: 'isNewDevice', type: 'boolean', description: 'Is new device' },
      { name: 'location', type: 'string', description: 'Geo location' },
    ],
  },
];

const discountSchema: SchemaField[] = [
  {
    name: 'customer',
    type: 'object',
    description: 'Customer info',
    fields: [
      { name: 'id', type: 'string', required: true, description: 'Customer ID' },
      { name: 'tier', type: 'string', description: 'Membership tier' },
      { name: 'totalPurchases', type: 'number', description: 'Total historical purchases' },
      { name: 'isNewCustomer', type: 'boolean', description: 'First time buyer' },
    ],
  },
  {
    name: 'cart',
    type: 'object',
    description: 'Shopping cart',
    fields: [
      { name: 'subtotal', type: 'number', required: true, description: 'Cart subtotal' },
      { name: 'itemCount', type: 'number', description: 'Number of items' },
      { name: 'categories', type: 'array', description: 'Item categories' },
      { name: 'hasCoupon', type: 'boolean', description: 'Has coupon applied' },
    ],
  },
  {
    name: 'promotion',
    type: 'object',
    description: 'Current promotions',
    fields: [
      { name: 'campaignId', type: 'string', description: 'Active campaign ID' },
      { name: 'isHoliday', type: 'boolean', description: 'Is holiday period' },
    ],
  },
];

// Sample rulesets
export function legacyExamples(t: Text) {
  const paymentRuleset: RuleSet = {
    config: {
      name: t('支付验证', 'Payment Validation', '付款驗證'),
      version: '1.0.0',
      description: 'Validate payment requests based on user and order information',
      inputSchema: paymentSchema,
      enableTrace: true,
    },
    startStepId: 'step_check_user',
    steps: [
      Step.decision({
        id: 'step_check_user',
        name: t('检查会员级别', 'Check User Level', '檢查會員等級'),
        description: 'Route based on user VIP level',
        branches: [
          Step.branch({
            id: 'branch_vip',
            label: t('VIP 会员', 'VIP User', 'VIP 會員'),
            condition: Condition.simple(Expr.variable('$.user.level'), 'eq', Expr.string('vip')),
            nextStepId: 'step_vip_discount',
          }),
          Step.branch({
            id: 'branch_gold',
            label: t('金卡会员', 'Gold User', '金卡會員'),
            condition: Condition.simple(Expr.variable('$.user.level'), 'eq', Expr.string('gold')),
            nextStepId: 'step_gold_discount',
          }),
        ],
        defaultNextStepId: 'step_check_amount',
      }),
      Step.action({
        id: 'step_vip_discount',
        name: t('应用 VIP 折扣', 'Apply VIP Discount', '套用 VIP 折扣'),
        description: 'Apply 20% discount for VIP users',
        assignments: [
          { name: 'discountRate', value: Expr.number(0.2) },
          { name: 'userTier', value: Expr.string('VIP') },
        ],
        logging: {
          message: Expr.string('VIP discount applied: 20%'),
          level: 'info',
        },
        nextStepId: 'step_approve',
      }),
      Step.action({
        id: 'step_gold_discount',
        name: t('应用金卡折扣', 'Apply Gold Discount', '套用金卡折扣'),
        description: 'Apply 10% discount for Gold users',
        assignments: [
          { name: 'discountRate', value: Expr.number(0.1) },
          { name: 'userTier', value: Expr.string('Gold') },
        ],
        nextStepId: 'step_check_amount',
      }),
      Step.decision({
        id: 'step_check_amount',
        name: t('检查订单金额', 'Check Order Amount', '檢查訂單金額'),
        description: 'Validate order amount limits',
        branches: [
          Step.branch({
            id: 'branch_high_amount',
            label: t('大额订单', 'High Amount', '大額訂單'),
            condition: Condition.simple(Expr.variable('$.order.amount'), 'gt', Expr.number(10000)),
            nextStepId: 'step_manual_review',
          }),
          Step.branch({
            id: 'branch_low_amount',
            label: t('小额订单', 'Low Amount', '小額訂單'),
            condition: Condition.simple(Expr.variable('$.order.amount'), 'lt', Expr.number(100)),
            nextStepId: 'step_fast_approve',
          }),
        ],
        defaultNextStepId: 'step_approve',
      }),
      Step.terminal({
        id: 'step_fast_approve',
        name: t('快速通过', 'Fast Approve', '快速通過'),
        code: 'FAST_APPROVED',
        message: Expr.string(
          t('小额订单快速通过', 'Small amount fast approved', '小額訂單快速通過')
        ),
        output: [
          { name: 'allowed', value: Expr.boolean(true) },
          { name: 'reviewRequired', value: Expr.boolean(false) },
        ],
      }),
      Step.terminal({
        id: 'step_approve',
        name: t('支付通过', 'Approve Payment', '付款通過'),
        code: 'APPROVED',
        message: Expr.string(t('支付已通过', 'Payment approved', '付款已通過')),
        output: [
          { name: 'allowed', value: Expr.boolean(true) },
          { name: 'message', value: Expr.string('Payment is allowed') },
        ],
      }),
      Step.terminal({
        id: 'step_manual_review',
        name: t('转人工复核', 'Manual Review Required', '轉人工複核'),
        code: 'PENDING_REVIEW',
        message: Expr.string(
          t('大额订单需人工复核', 'High amount requires manual review', '大額訂單需人工複核')
        ),
        output: [
          { name: 'allowed', value: Expr.boolean(false) },
          { name: 'reviewRequired', value: Expr.boolean(true) },
          { name: 'reason', value: Expr.string('Amount exceeds auto-approval limit') },
        ],
      }),
    ],
    groups: [
      {
        id: 'stage_1',
        name: t('会员验证', 'Stage 1: User Verification', '會員驗證'),
        description: 'Verify user identity and apply user-level discounts',
        color: '#1e3a5f',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_check_user', 'step_vip_discount', 'step_gold_discount'],
      },
      {
        id: 'stage_2',
        name: t('金额检查', 'Stage 2: Amount Validation', '金額檢查'),
        description: 'Check order amount and apply appropriate rules',
        color: '#4d3319',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_check_amount'],
      },
      {
        id: 'stage_3',
        name: t('支付结果', 'Stage 3: Result Output', '付款結果'),
        description: 'Final decision and output generation',
        color: '#1e4d2b',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_fast_approve', 'step_approve', 'step_manual_review'],
      },
    ],
    metadata: {
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  };

  const riskRuleset: RuleSet = {
    config: {
      name: t('风险评估', 'Risk Assessment', '風險評估'),
      version: '1.0.0',
      description: 'Evaluate transaction risk level',
      inputSchema: riskSchema,
      enableTrace: true,
    },
    startStepId: 'step_check_amount_risk',
    steps: [
      Step.decision({
        id: 'step_check_amount_risk',
        name: t('检查交易金额', 'Check Transaction Amount', '檢查交易金額'),
        description: 'Initial amount-based risk check',
        branches: [
          Step.branch({
            id: 'branch_very_high',
            label: t('超大额交易', 'Very High Amount', '超大額交易'),
            condition: Condition.simple(
              Expr.variable('$.transaction.amount'),
              'gt',
              Expr.number(50000)
            ),
            nextStepId: 'step_block',
          }),
          Step.branch({
            id: 'branch_high',
            label: t('大额订单', 'High Amount', '大額訂單'),
            condition: Condition.simple(
              Expr.variable('$.transaction.amount'),
              'gt',
              Expr.number(10000)
            ),
            nextStepId: 'step_check_user_risk',
          }),
        ],
        defaultNextStepId: 'step_check_device',
      }),
      Step.decision({
        id: 'step_check_user_risk',
        name: t('检查风险评分', 'Check User Risk Score', '檢查風險評分'),
        description: 'Evaluate user historical risk',
        branches: [
          Step.branch({
            id: 'branch_high_risk',
            label: t('高风险', 'High Risk Score', '高風險'),
            condition: Condition.simple(Expr.variable('$.user.riskScore'), 'gt', Expr.number(70)),
            nextStepId: 'step_block',
          }),
          Step.branch({
            id: 'branch_medium_risk',
            label: t('中风险', 'Medium Risk', '中風險'),
            condition: Condition.simple(Expr.variable('$.user.riskScore'), 'gt', Expr.number(40)),
            nextStepId: 'step_require_2fa',
          }),
        ],
        defaultNextStepId: 'step_check_device',
      }),
      Step.decision({
        id: 'step_check_device',
        name: t('检查设备', 'Check Device', '檢查裝置'),
        description: 'Device verification',
        branches: [
          Step.branch({
            id: 'branch_new_device',
            label: t('新设备', 'New Device', '新裝置'),
            condition: Condition.simple(
              Expr.variable('$.device.isNewDevice'),
              'eq',
              Expr.boolean(true)
            ),
            nextStepId: 'step_require_2fa',
          }),
        ],
        defaultNextStepId: 'step_pass',
      }),
      Step.action({
        id: 'step_require_2fa',
        name: t('要求双重验证', 'Require 2FA Verification', '要求雙重驗證'),
        description: 'Set up 2FA requirement',
        assignments: [
          { name: 'requires2FA', value: Expr.boolean(true) },
          { name: 'riskLevel', value: Expr.string('medium') },
        ],
        logging: {
          message: Expr.string('2FA verification required'),
          level: 'warn',
        },
        nextStepId: 'step_pending_2fa',
      }),
      Step.terminal({
        id: 'step_pass',
        name: t('低风险通过', 'Low Risk - Pass', '低風險通過'),
        code: 'PASS',
        message: Expr.string(t('交易通过', 'Transaction approved', '交易通過')),
        output: [
          { name: 'riskLevel', value: Expr.string('low') },
          { name: 'action', value: Expr.string('allow') },
        ],
      }),
      Step.terminal({
        id: 'step_pending_2fa',
        name: t('等待双重验证', 'Pending 2FA', '等待雙重驗證'),
        code: 'PENDING_2FA',
        message: Expr.string(t('需要双重验证', 'Requires 2FA verification', '需要雙重驗證')),
        output: [
          { name: 'riskLevel', value: Expr.string('medium') },
          { name: 'action', value: Expr.string('challenge') },
          { name: 'challengeType', value: Expr.string('2fa') },
        ],
      }),
      Step.terminal({
        id: 'step_block',
        name: t('拦截交易', 'Block Transaction', '阻擋交易'),
        code: 'BLOCKED',
        message: Expr.string(
          t('交易因高风险被拦截', 'Transaction blocked due to high risk', '交易因高風險被阻擋')
        ),
        output: [
          { name: 'riskLevel', value: Expr.string('high') },
          { name: 'action', value: Expr.string('block') },
        ],
      }),
    ],
    groups: [
      {
        id: 'risk_stage_1',
        name: t('初步风险检查', 'Stage 1: Initial Risk Check', '初步風險檢查'),
        description: 'Check transaction amount and user risk score',
        color: '#4d1e1e',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_check_amount_risk', 'step_check_user_risk'],
      },
      {
        id: 'risk_stage_2',
        name: t('设备验证', 'Stage 2: Device Verification', '裝置驗證'),
        description: 'Verify device and apply 2FA if needed',
        color: '#3d1e5f',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_check_device', 'step_require_2fa'],
      },
      {
        id: 'risk_stage_3',
        name: t('最终判定', 'Stage 3: Final Decision', '最終判定'),
        description: 'Output risk assessment result',
        color: '#1e4d2b',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_pass', 'step_pending_2fa', 'step_block'],
      },
    ],
    metadata: {
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  };

  const discountRuleset: RuleSet = {
    config: {
      name: t('折扣计算', 'Discount Calculator', '折扣計算'),
      version: '1.0.0',
      description: 'Calculate applicable discounts based on customer and cart',
      inputSchema: discountSchema,
      enableTrace: true,
    },
    startStepId: 'step_check_new_customer',
    steps: [
      Step.decision({
        id: 'step_check_new_customer',
        name: t('识别新客户', 'Check New Customer', '識別新客戶'),
        description: 'Special handling for first-time buyers',
        branches: [
          Step.branch({
            id: 'branch_new',
            label: t('新客户', 'New Customer', '新客戶'),
            condition: Condition.simple(
              Expr.variable('$.customer.isNewCustomer'),
              'eq',
              Expr.boolean(true)
            ),
            nextStepId: 'step_new_customer_bonus',
          }),
        ],
        defaultNextStepId: 'step_check_tier',
      }),
      Step.action({
        id: 'step_new_customer_bonus',
        name: t('新客户优惠', 'New Customer Bonus', '新客戶優惠'),
        description: 'Apply new customer welcome discount',
        assignments: [
          { name: 'welcomeDiscount', value: Expr.number(0.15) },
          { name: 'bonusPoints', value: Expr.number(500) },
        ],
        logging: {
          message: Expr.string('New customer welcome offer applied'),
          level: 'info',
        },
        nextStepId: 'step_check_cart_size',
      }),
      Step.decision({
        id: 'step_check_tier',
        name: t('检查会员等级', 'Check Membership Tier', '檢查會員等級'),
        description: 'Apply tier-based discounts',
        branches: [
          Step.branch({
            id: 'branch_platinum',
            label: t('白金会员', 'Platinum Tier', '白金會員'),
            condition: Condition.simple(
              Expr.variable('$.customer.tier'),
              'eq',
              Expr.string('platinum')
            ),
            nextStepId: 'step_platinum_discount',
          }),
          Step.branch({
            id: 'branch_gold_tier',
            label: t('金卡会员', 'Gold Tier', '金卡會員'),
            condition: Condition.simple(
              Expr.variable('$.customer.tier'),
              'eq',
              Expr.string('gold')
            ),
            nextStepId: 'step_gold_tier_discount',
          }),
          Step.branch({
            id: 'branch_silver_tier',
            label: t('银卡会员', 'Silver Tier', '銀卡會員'),
            condition: Condition.simple(
              Expr.variable('$.customer.tier'),
              'eq',
              Expr.string('silver')
            ),
            nextStepId: 'step_silver_discount',
          }),
        ],
        defaultNextStepId: 'step_check_cart_size',
      }),
      Step.action({
        id: 'step_platinum_discount',
        name: t('白金折扣', 'Platinum Discount', '白金折扣'),
        assignments: [
          { name: 'tierDiscount', value: Expr.number(0.25) },
          { name: 'freeShipping', value: Expr.boolean(true) },
        ],
        nextStepId: 'step_check_cart_size',
      }),
      Step.action({
        id: 'step_gold_tier_discount',
        name: t('金卡折扣', 'Gold Tier Discount', '金卡折扣'),
        assignments: [
          { name: 'tierDiscount', value: Expr.number(0.15) },
          { name: 'freeShipping', value: Expr.boolean(true) },
        ],
        nextStepId: 'step_check_cart_size',
      }),
      Step.action({
        id: 'step_silver_discount',
        name: t('银卡折扣', 'Silver Discount', '銀卡折扣'),
        assignments: [{ name: 'tierDiscount', value: Expr.number(0.1) }],
        nextStepId: 'step_check_cart_size',
      }),
      Step.decision({
        id: 'step_check_cart_size',
        name: t('检查购物车金额', 'Check Cart Size', '檢查購物車金額'),
        description: 'Volume-based discounts',
        branches: [
          Step.branch({
            id: 'branch_large_cart',
            label: t('大额购物车', 'Large Cart', '大額購物車'),
            condition: Condition.simple(Expr.variable('$.cart.subtotal'), 'gt', Expr.number(500)),
            nextStepId: 'step_bulk_discount',
          }),
        ],
        defaultNextStepId: 'step_check_holiday',
      }),
      Step.action({
        id: 'step_bulk_discount',
        name: t('批量折扣', 'Bulk Order Discount', '大量訂單折扣'),
        assignments: [{ name: 'bulkDiscount', value: Expr.number(0.05) }],
        nextStepId: 'step_check_holiday',
      }),
      Step.decision({
        id: 'step_check_holiday',
        name: t('检查假日促销', 'Check Holiday Promotion', '檢查假日促銷'),
        branches: [
          Step.branch({
            id: 'branch_holiday',
            label: t('假日', 'Holiday Period', '假日'),
            condition: Condition.simple(
              Expr.variable('$.promotion.isHoliday'),
              'eq',
              Expr.boolean(true)
            ),
            nextStepId: 'step_holiday_bonus',
          }),
        ],
        defaultNextStepId: 'step_calculate_final',
      }),
      Step.action({
        id: 'step_holiday_bonus',
        name: t('假日优惠', 'Holiday Bonus', '假日優惠'),
        assignments: [
          { name: 'holidayBonus', value: Expr.number(0.05) },
          { name: 'giftWrapping', value: Expr.boolean(true) },
        ],
        nextStepId: 'step_calculate_final',
      }),
      Step.terminal({
        id: 'step_calculate_final',
        name: t('计算最终折扣', 'Calculate Final Discount', '計算最終折扣'),
        code: 'DISCOUNT_CALCULATED',
        message: Expr.string(t('折扣计算完成', 'Discount calculation complete', '折扣計算完成')),
        output: [
          { name: 'success', value: Expr.boolean(true) },
          { name: 'discountApplied', value: Expr.boolean(true) },
        ],
      }),
    ],
    groups: [
      {
        id: 'discount_stage_1',
        name: t('客户分析', 'Stage 1: Customer Analysis', '客戶分析'),
        description: 'Analyze customer type and membership tier',
        color: '#1e3a5f',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: [
          'step_check_new_customer',
          'step_new_customer_bonus',
          'step_check_tier',
          'step_platinum_discount',
          'step_gold_tier_discount',
          'step_silver_discount',
        ],
      },
      {
        id: 'discount_stage_2',
        name: t('订单分析', 'Stage 2: Order Analysis', '訂單分析'),
        description: 'Apply volume and promotional discounts',
        color: '#4d3319',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: [
          'step_check_cart_size',
          'step_bulk_discount',
          'step_check_holiday',
          'step_holiday_bonus',
        ],
      },
      {
        id: 'discount_stage_3',
        name: t('最终计算', 'Stage 3: Final Calculation', '最終計算'),
        description: 'Calculate and output final discount',
        color: '#1e4d2b',
        position: { x: 0, y: 0 },
        size: { width: 400, height: 300 },
        stepIds: ['step_calculate_final'],
      },
    ],
    metadata: {
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  };

  // Initialize files

  return [
    {
      id: 'payment',
      name: 'payment_validation.ordo',
      ruleset: paymentRuleset,
      input: sampleInputData.file_1,
    },
    {
      id: 'risk',
      name: 'risk_assessment.ordo',
      ruleset: riskRuleset,
      input: sampleInputData.file_2,
    },
    {
      id: 'discount',
      name: 'discount_calculator.ordo',
      ruleset: discountRuleset,
      input: sampleInputData.file_3,
    },
  ];
}
