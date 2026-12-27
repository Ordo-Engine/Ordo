<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { Braces, RotateCcw, SlidersHorizontal, CircleHelp } from '@lucide/vue';
import type { RuleSet } from '@ordo-engine/editor-core';
import { copy, pretty, quickField, refundInput } from '../scenarios';
import { parseInput, readPath } from '../decision';
import { t } from '../locale';

const props = defineProps<{
  sample?: string;
  rules: RuleSet;
  input: string;
  initial: string;
  compact?: boolean;
}>();
const emit = defineEmits<{ input: [value: string]; rules: [value: RuleSet] }>();
const refund = computed(() => props.sample === 'refund');
const payment = computed(() => props.sample === 'payment');
const target = computed(() => (refund.value ? 200 : 400));
const quick = computed(() => quickField(props.rules, props.sample));
const json = ref(false);
const data = computed(() => {
  try {
    return parseInput(props.input, t);
  } catch {
    return null;
  }
});
const simple = computed(() => !!data.value && (refund.value || payment.value));
const raw = computed(() => !simple.value || json.value);
function setLimit(value: number) {
  const rules = copy(props.rules);
  const field = quickField(rules, props.sample);
  if (field) {
    field.value = Number.isFinite(value) ? value : null;
    emit('rules', rules);
  }
}
function value(path: string) {
  return data.value ? readPath(data.value, path) : null;
}
function numberValue(path: string) {
  const n = value(path);
  return typeof n === 'number' ? n : '';
}
function update(group: 'order' | 'user' | 'customer', key: string, v: string | number) {
  if (!data.value) return;
  const obj = copy(data.value);
  const parent = obj[group];
  obj[group] = {
    ...(parent && typeof parent === 'object' ? parent : {}),
    [key]: typeof v === 'number' && !Number.isFinite(v) ? null : v,
  };
  emit('input', pretty(obj));
}
function preset(days: number) {
  emit('input', pretty(refundInput(days === 1 ? 129 : 15, days)));
}
function num(e: Event) {
  return (e.target as HTMLInputElement).valueAsNumber;
}
function str(e: Event) {
  return (e.target as HTMLInputElement).value;
}
function setLevel(level: string) {
  if (!data.value) return;
  const user = data.value.user as Record<string, unknown> | undefined;
  if (!user?.id) emit('input', pretty({ ...data.value, user: { ...user, id: 'demo', level } }));
  else update('user', 'level', level);
}
watch(
  () => props.sample,
  () => (json.value = false)
);
</script>
<template>
  <div class="input-block" :class="{ compact }">
    <section v-if="quick && !compact" class="rule-tune">
      <div class="pane-title">
        <h2><SlidersHorizontal />{{ t('调整规则', 'Adjust rule', '調整規則') }}</h2>
      </div>
      <label class="line-label" for="rule-limit">{{
        refund
          ? t('自动退款上限', 'Auto-refund limit', '自動退款上限')
          : t('大额复核门槛', 'Review threshold', '大額複核門檻')
      }}</label>
      <div class="limit-line">
        <div class="number-wrap">
          <span>¥</span
          ><input
            id="rule-limit"
            type="number"
            min="0"
            step="0.01"
            inputmode="decimal"
            :value="quick.value"
            @input="setLimit(num($event))"
          />
        </div>
        <button
          class="outline quick-change"
          type="button"
          @click="setLimit(quick.value === target ? (refund ? 100 : 10000) : target)"
        >
          {{ t('调到', 'Set to', '調到') }} ¥{{
            quick.value === target ? (refund ? 100 : 10000) : target
          }}
        </button>
      </div>
      <p v-if="refund" class="quiet">
        {{
          t(
            '金额等于上限时也可以自动退款。',
            'The limit includes orders at the exact amount.',
            '金額等於上限時也可以自動退款。'
          )
        }}
      </p>
      <p v-else class="quiet">
        {{
          t(
            '试试金卡订单。VIP 会跳过金额检查。',
            'Use Gold to test the amount. VIP skips this check.',
            '試試金卡訂單。VIP 會跳過金額檢查。'
          )
        }}
      </p>
    </section>
    <section class="request">
      <div class="pane-title">
        <h2>
          {{
            refund || payment
              ? t('模拟订单', 'Sample order', '模擬訂單')
              : t('输入数据', 'Input', '輸入資料')
          }}
        </h2>
        <div class="actions">
          <button v-if="simple" class="text-button" @click="json = !json">
            <Braces />{{ json ? t('表单', 'Fields', '表單') : 'JSON' }}
          </button>
          <button
            class="icon-button"
            :title="t('恢复示例输入', 'Restore sample input', '還原範例輸入')"
            :aria-label="t('恢复示例输入', 'Restore sample input', '還原範例輸入')"
            @click="emit('input', initial)"
          >
            <RotateCcw />
          </button>
        </div>
      </div>
      <template v-if="!raw">
        <div v-if="refund" class="preset-list">
          <button
            :aria-pressed="
              value('order.days_since_delivery') === 1 &&
              value('order.amount') === 129 &&
              value('customer.refunds_90d') === 0
            "
            @click="preset(1)"
          >
            {{ t('昨天签收', 'Delivered yesterday', '昨天簽收') }}
          </button>
          <button
            :aria-pressed="
              value('order.days_since_delivery') === 31 &&
              value('order.amount') === 15 &&
              value('customer.refunds_90d') === 0
            "
            @click="preset(31)"
          >
            {{ t('签收 31 天', '31 days ago', '簽收 31 天') }}
          </button>
        </div>
        <div v-if="payment" class="preset-list">
          <button
            v-for="level in ['gold', 'vip', 'normal']"
            :key="level"
            :aria-pressed="value('user.level') === level"
            @click="setLevel(level)"
          >
            {{
              level === 'gold'
                ? t('金卡', 'Gold', '金卡')
                : level === 'normal'
                  ? t('普通', 'Standard', '一般')
                  : 'VIP'
            }}
          </button>
        </div>
        <div class="field-grid">
          <label
            >{{ t('订单金额', 'Order amount', '訂單金額')
            }}<span class="field"
              ><span>¥</span
              ><input
                id="amount"
                type="number"
                inputmode="decimal"
                min="0"
                step="0.01"
                :value="numberValue('order.amount')"
                @input="update('order', 'amount', num($event))" /></span
          ></label>
          <template v-if="refund">
            <label
              >{{ t('签收天数', 'Days since delivery', '簽收天數')
              }}<span class="field"
                ><input
                  id="days"
                  type="number"
                  min="0"
                  inputmode="numeric"
                  :value="numberValue('order.days_since_delivery')"
                  @input="update('order', 'days_since_delivery', num($event))"
                /><span>{{ t('天', 'days', '天') }}</span></span
              ></label
            >
            <label
              >{{ t('近 90 天退款次数', 'Refunds in 90 days', '近 90 天退款次數')
              }}<span class="field"
                ><input
                  id="count"
                  type="number"
                  min="0"
                  inputmode="numeric"
                  :value="numberValue('customer.refunds_90d')"
                  @input="update('customer', 'refunds_90d', num($event))"
                /><span>{{ t('次', 'times', '次') }}</span></span
              ></label
            >
          </template>
          <label v-else
            >{{ t('用户编号', 'User ID', '使用者編號')
            }}<span class="field"
              ><input :value="value('user.id')" @input="update('user', 'id', str($event))" /></span
          ></label>
        </div>
      </template>
      <template v-else>
        <textarea
          class="request-json"
          :value="input"
          :aria-label="t('输入 JSON', 'Input JSON', '輸入 JSON')"
          spellcheck="false"
          @input="emit('input', str($event))"
        ></textarea>
        <button class="text-button" :disabled="!data" @click="emit('input', pretty(data))">
          {{ t('格式化', 'Format', '格式化') }}
        </button>
      </template>
    </section>
    <p v-if="!compact && !quick" class="quiet helper">
      <CircleHelp />{{
        t(
          '在表单或流程图中编辑规则，再用这里的数据试算。',
          'Edit the rule in Form or Flow, then run it with this input.',
          '在表單或流程圖編輯規則，再用這份資料試算。'
        )
      }}
    </p>
  </div>
</template>
