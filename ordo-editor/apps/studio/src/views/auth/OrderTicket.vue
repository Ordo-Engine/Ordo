<script setup lang="ts">
/** One refund order, 132 by 78, drawn around its centre. For use inside an SVG. */
import { computed } from 'vue';
import { useI18n } from 'vue-i18n';
import type { Order, Verdict } from './refund-orders';

const props = defineProps<{ order: Order; verdict?: Verdict }>();
const { t } = useI18n();
const note = computed(() => {
  const { days, refunds } = props.order;
  if (refunds >= 3) return t('auth.orders.refunded', { n: refunds });
  return days === 1 ? t('auth.orders.yesterday') : t('auth.orders.delivered', { n: days });
});
</script>

<template>
  <g class="ticket">
    <path
      class="ticket__paper"
      d="M-58-39H58a8 8 0 0 1 8 8v16a6 6 0 0 0 0 12v34a8 8 0 0 1-8 8H-58a8 8 0 0 1-8-8V-3a6 6 0 0 0 0-12v-16a8 8 0 0 1 8-8Z"
    />
    <text class="ticket__amount" x="-52" y="-1">¥{{ order.amount }}</text>
    <text class="ticket__note" x="-52" y="24">{{ note }}</text>
    <g v-if="verdict" :class="`ticket__verdict is-${verdict}`" transform="translate(58 -34)">
      <circle r="15" />
      <path v-if="verdict === 'auto'" d="m-6 0 4.5 4.5L6.5-4" />
      <path v-else d="M0-7.5a3.6 3.6 0 1 1 0 7.2 3.6 3.6 0 0 1 0-7.2M-7 8a7 5 0 0 1 14 0" />
    </g>
  </g>
</template>

<style scoped>
.ticket__paper {
  fill: var(--auth-paper);
  stroke: var(--auth-ink);
  stroke-width: 1.8;
}

.ticket__amount {
  fill: var(--auth-ink);
  font-size: 23px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.ticket__note {
  fill: var(--auth-muted);
  font-size: 13px;
}

.ticket__verdict {
  fill: none;
  stroke: white;
  stroke-width: 2.4;
  stroke-linecap: round;
  stroke-linejoin: round;
}

.ticket__verdict circle {
  stroke: var(--auth-ink);
  stroke-width: 1.8;
}

.is-auto circle {
  fill: #00794f;
}

.is-manual circle {
  fill: #ffdf91;
}

.is-manual path {
  stroke: #132341;
}
</style>
