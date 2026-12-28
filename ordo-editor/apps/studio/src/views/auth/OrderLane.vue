<script setup lang="ts">
/** Refund orders come to the card from the left and leave it sorted. */
import OrderTicket from './OrderTicket.vue';
import { decide, ORDERS, type Verdict } from './refund-orders';

defineProps<{ offline: boolean }>();

const TILT = [-5, 4, -3, 6, -4];
const coming = [0, 1, 2, 3, 4].map((i) => ({
  order: ORDERS[i],
  place: `translate(${-350 - i * 188} ${i % 2 ? 14 : -10}) rotate(${TILT[i]}) scale(1.12)`,
}));

/** Four sorted orders per branch, starting with those that aren't also waiting next to the card. */
function branch(verdict: Verdict, x: number, y: number) {
  const orders = ORDERS.filter((order) => decide(order) === verdict).reverse();
  return [0, 1, 2, 3].map((i) => ({
    order: orders[i % orders.length],
    verdict,
    place: `translate(${x + i * 190} ${y}) rotate(${TILT[(i + 2) % 5]}) scale(1.12)`,
  }));
}
const gone = [...branch('auto', 410, -128), ...branch('manual', 446, 132)];
</script>

<template>
  <svg class="lane" aria-hidden="true">
    <svg x="50%" y="50%" overflow="visible">
      <g class="lane__line" :class="{ 'is-cut': offline }">
        <path d="M-1400 0H205" />
        <path d="M205 0C300 0 250-128 350-128H1400M205 0C300 0 250 132 350 132H1400" />
      </g>
      <OrderTicket
        v-for="item in coming"
        :key="item.place"
        :order="item.order"
        :transform="item.place"
      />
      <OrderTicket
        v-for="item in gone"
        :key="item.place"
        :order="item.order"
        :verdict="item.verdict"
        :transform="item.place"
      />
    </svg>
  </svg>
</template>

<style scoped>
.lane {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  overflow: hidden;
}

.lane__line {
  fill: none;
  stroke: var(--auth-blue);
  stroke-width: 2;
}

.lane__line.is-cut {
  stroke: var(--auth-muted);
  stroke-dasharray: 3 9;
}

/* No room beside the card */
@media (max-width: 760px) {
  .lane {
    display: none;
  }
}
</style>
