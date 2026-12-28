<script setup lang="ts">
/** The support bun of ordoengine.com, leaning on the card and minding what is typed. */
import { computed, onUnmounted, ref, watch } from 'vue';
import type { Mood } from './mood';

const props = defineProps<{ mood: Mood }>();

/** From the paws on the card to the eyes. */
const ARMS = [
  { side: 'left', arm: 'M42 94 56 67', fingers: 'm53 57-2 7m8-6-1 7' },
  { side: 'right', arm: 'M120 94 94 67', fingers: 'm97 57 2 7m-8-6 1 7' },
];

const refusing = ref(false);
let timer = 0;
watch(
  () => props.mood.refused,
  () => {
    refusing.value = true;
    clearTimeout(timer);
    timer = window.setTimeout(() => (refusing.value = false), 600);
  }
);
onUnmounted(() => clearTimeout(timer));

const covering = computed(
  () => props.mood.field === 'password' && !refusing.value && !props.mood.happy
);
const eyes = computed(() => ({
  transform:
    props.mood.field === 'text'
      ? `translate(${(props.mood.caret * 8 - 4).toFixed(1)}px, 2px)`
      : 'none',
}));
</script>

<template>
  <svg
    class="bao"
    :class="{
      'is-covering': covering,
      'is-peeking': covering && mood.revealed,
      'is-refusing': refusing,
      'is-offline': mood.offline,
      'is-happy': mood.happy,
    }"
    viewBox="0 0 168 110"
    fill="none"
    stroke="#132341"
    stroke-width="4"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <g class="bao__cable">
      <circle cx="-32" cy="93" r="6" stroke-width="3" />
      <path class="is-in" d="M23 78C18 94-30 70-32 88" />
      <path class="is-out" d="M23 78C16 96-6 92-20 68" />
      <path class="is-out" d="m-20 68-5-9" stroke-width="9" />
    </g>
    <path class="bao__spark is-out" d="m-45 88-7-3m13-6-4-7m17 8 4-6" />

    <g class="bao__head">
      <path class="bao__band" d="M24 74C7-4 145-16 138 74" stroke-width="9" />
      <path
        fill="#fff"
        d="M29 92C11 56 43 42 58 31c7-6 8-13 16-6 4-10 13-8 16 0 9-8 12 3 19 8 27 18 35 39 18 60Z"
      />
      <path d="M73 33q-4 9-15 15m24-15q-1 9 2 14m7-14q2 8 12 13" />
      <path d="M39 76h7m58 0h7" stroke="#ffaf7c" stroke-width="5" />
      <g class="bao__eyes is-open" fill="#132341" stroke="none" :style="eyes">
        <circle cx="55" cy="66" r="5" />
        <circle cx="95" cy="66" r="5" />
      </g>
      <path class="bao__eyes is-glad" d="M49 67q6-8 12 0m28 0q6-8 12 0" />
      <path class="bao__eyes is-shut" d="M49 67h12m28 0h12" />
      <path d="M125 76q0 8-38 6" />
      <rect x="76" y="78" width="14" height="6" rx="3" fill="#132341" />
      <g class="bao__cups">
        <rect x="16" y="55" width="14" height="25" rx="7" />
        <rect x="125" y="52" width="17" height="29" rx="8" />
      </g>
      <path class="bao__spark is-in" d="m140 25 9-8m-2 19 13-2" />
    </g>

    <path
      fill="#fff"
      d="M31 95c0-15 22-15 22 0 0 11-22 11-22 0Zm78 0c0-15 22-15 22 0 0 11-22 11-22 0Z"
    />
    <g v-for="{ side, arm, fingers } in ARMS" :key="side" :class="`bao__arm is-${side}`">
      <path class="bao__reach" :d="arm" pathLength="1" stroke-width="26" />
      <path class="bao__reach" :d="arm" pathLength="1" stroke="#fff" stroke-width="18" />
      <path class="bao__fingers" :d="fingers" stroke-width="3" />
    </g>
  </svg>
</template>

<style scoped>
.bao {
  overflow: visible;
}

.bao__band,
.bao__cable {
  stroke: var(--auth-band);
}

.bao__cable circle,
.bao__cups {
  fill: #4776ff;
}

.bao__spark {
  stroke: var(--auth-blue);
}

.bao__eyes {
  transition: transform 0.12s ease-out;
}

/* One pair of eyes at a time: glad, else shut, else open. */
.bao__eyes:not(.is-open),
.is-happy .bao__eyes.is-open,
.is-refusing .bao__eyes.is-open,
.is-offline .bao__eyes.is-open {
  visibility: hidden;
}

.is-happy .bao__eyes.is-glad,
.is-refusing:not(.is-happy) .bao__eyes.is-shut,
.is-offline:not(.is-happy) .bao__eyes.is-shut {
  visibility: visible;
}

/* The headset is plugged into the card, until the server is gone. */
.bao:not(.is-offline) .is-out,
.is-offline .is-in {
  visibility: hidden;
}

.is-offline .bao__cable circle {
  fill: var(--auth-paper);
}

.is-offline .bao__cups {
  fill: #9aa9c4;
}

/* An arm is a line that grows from its paw, so it can turn back at any point. */
.bao__reach {
  stroke-dasharray: 0.001 2;
  transition: stroke-dasharray 0.18s ease-out;
}

.bao__arm {
  opacity: 0;
  transition: opacity 0s 0.18s;
}

.is-covering .bao__arm {
  opacity: 1;
  transition-delay: 0s;
}

.is-covering .bao__reach {
  stroke-dasharray: 1 2;
}

.bao__fingers {
  opacity: 0;
}

.is-covering .bao__fingers {
  opacity: 1;
  transition: opacity 0.08s 0.14s;
}

/* The password is shown on purpose, so one eye may look. */
.is-peeking .is-right .bao__reach {
  stroke-dasharray: 0.4 2;
}

.is-peeking .is-right .bao__fingers {
  opacity: 0;
  transition: none;
}

.is-refusing .bao__head {
  animation: bao-refuse 0.6s ease-in-out;
}

.is-happy {
  animation: bao-hop 0.45s ease-out;
}

@keyframes bao-refuse {
  20%,
  60% {
    transform: translateX(-7px);
  }

  40%,
  80% {
    transform: translateX(7px);
  }
}

@keyframes bao-hop {
  40% {
    transform: translateY(-14px);
  }
}

@media (prefers-reduced-motion: reduce) {
  .bao,
  .bao * {
    animation: none !important;
    transition: none !important;
  }
}
</style>
