<script setup lang="ts">
/** The frame of the pages before signing in. The form is where refund orders get sorted. */
import { onMounted, onUnmounted, reactive, watchEffect } from 'vue';
import { useI18n } from 'vue-i18n';
import { LOCALE_OPTIONS, setLocale, type Locale } from '@/i18n';
import { useSystemStore } from '@/stores/system';
import platformLogo from '@/assets/platform-logo.png';
import BaoMark from './BaoMark.vue';
import OrderLane from './OrderLane.vue';
import { readField, type Mood } from './mood';

const props = defineProps<{ title: string; refused: number; happy: boolean }>();
const { t, locale } = useI18n();
const system = useSystemStore();

const mood = reactive<Mood>({
  field: null,
  caret: 0,
  revealed: false,
  refused: 0,
  offline: false,
  happy: false,
});
watchEffect(() => {
  mood.refused = props.refused;
  mood.offline = system.failed;
  mood.happy = props.happy;
});

// Moving between fields is a loss of focus and a new one. Only what comes out of it counts.
let timer = 0;
function follow() {
  clearTimeout(timer);
  timer = window.setTimeout(() => Object.assign(mood, readField(document.activeElement)));
}
// WebKit doesn't report the focus given while the page opens.
onMounted(follow);
onUnmounted(() => clearTimeout(timer));
</script>

<template>
  <div class="auth">
    <header class="auth__bar">
      <img :src="platformLogo" alt="" />
      <strong>Ordo</strong>
      <select
        :value="locale"
        :aria-label="t('settings.languageLabel')"
        @change="setLocale(($event.target as HTMLSelectElement).value as Locale)"
      >
        <option v-for="option in LOCALE_OPTIONS" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
    </header>
    <main class="auth__main">
      <OrderLane :offline="mood.offline" />
      <div class="auth__card">
        <BaoMark class="auth__bao" :mood="mood" />
        <section
          class="auth__panel"
          aria-labelledby="auth-title"
          @focusin="follow"
          @focusout="follow"
          @input="follow"
          @click="follow"
        >
          <h1 id="auth-title">{{ title }}</h1>
          <slot />
          <footer v-if="$slots.footer" class="auth__footer"><slot name="footer" /></footer>
        </section>
      </div>
    </main>
  </div>
</template>

<style scoped>
.auth {
  --auth-ground: #edf4ff;
  --auth-dot: #c3d5f2;
  --auth-ink: #132341;
  --auth-muted: #51617a;
  --auth-blue: #234fdf;
  --auth-paper: #ffffff;
  --auth-sheet: #a8c5ff;
  --auth-sheet-edge: #7299ee;
  --auth-band: #132341;

  /* The body doesn't scroll, and a phone on its side is lower than the form. */
  position: relative;
  height: 100vh;
  height: 100dvh;
  overflow: hidden auto;
  display: flex;
  flex-direction: column;
  background: var(--auth-ground) radial-gradient(var(--auth-dot) 1px, transparent 1.2px) 0 0/20px
    20px;
  color: var(--auth-ink);
}

[data-theme='dark'] .auth {
  --auth-ground: #111a2c;
  --auth-dot: #2a3a5c;
  --auth-ink: #dbe6fb;
  --auth-muted: #a3b3cf;
  --auth-blue: #7c9fff;
  --auth-paper: #1b2740;
  --auth-sheet: #2b4585;
  --auth-sheet-edge: #4a6cc0;
  --auth-band: #9db9ff;
}

/* The form keeps the controls of the studio, on the paper of the picture. */
[data-theme='dark'] .auth__panel {
  --ordo-bg-input: #131d32;
  --ordo-control-border: #546789;
  --ordo-border-light: #2c3b59;
  --ordo-text-primary: #dbe6fb;
  --ordo-text-secondary: #a9b7d0;
}

.auth__bar {
  position: relative;
  z-index: 2;
  flex-shrink: 0;
  height: 64px;
  padding: 0 28px;
  display: flex;
  align-items: center;
  gap: 8px;
}

.auth__bar img {
  width: 32px;
  height: 32px;
  object-fit: contain;
}

.auth__bar strong {
  font-size: 21px;
  letter-spacing: -0.01em;
}

.auth__bar select {
  height: 32px;
  margin-left: auto;
  padding: 0 4px;
  border: 1px solid transparent;
  border-radius: var(--ordo-radius-md);
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}

.auth__bar option {
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
}

.auth__bar select:hover {
  border-color: currentColor;
}

.auth__bar select:focus-visible {
  outline: 2px solid var(--auth-blue);
}

.auth__main {
  position: relative;
  flex: 1 0 auto;
  /* Room for the bun, which keeps the two of them in the middle of the window. */
  padding: 124px 16px 56px;
  display: grid;
  place-items: center;
}

.auth__card {
  position: relative;
  width: 100%;
  max-width: 400px;
}

.auth__card::before {
  content: '';
  position: absolute;
  inset: 2px -5px 2px 5px;
  border: 1.5px solid var(--auth-sheet-edge);
  border-radius: 16px;
  background: var(--auth-sheet);
  transform: rotate(3deg);
}

.auth__panel {
  position: relative;
  padding: 32px;
  border: 1.8px solid var(--auth-ink);
  border-radius: 16px;
  background: var(--auth-paper);
  box-shadow: 0 5px 0 var(--auth-ink);
}

.auth__panel h1 {
  margin: 0 0 24px;
  font-size: 22px;
  font-weight: 700;
  line-height: 1.4;
  overflow-wrap: anywhere;
}

.auth__bao {
  position: absolute;
  z-index: 1;
  top: -117px;
  left: 50%;
  width: 218px;
  margin-left: -106px;
  pointer-events: none;
}

/* Low windows: the bun may reach up between the logo and the language. */
@media (max-height: 820px) {
  .auth__main {
    padding: 76px 16px 24px;
  }
}

@media (max-width: 760px) {
  .auth__bar {
    height: 52px;
    padding: 0 16px;
  }

  .auth__main {
    padding: 112px 16px 32px;
    place-items: start center;
  }

  .auth__card::before {
    transform: rotate(1.6deg);
  }

  .auth__panel {
    padding: 24px 20px;
  }

  .auth__bao {
    top: -96px;
    width: 180px;
    margin-left: -88px;
  }
}

/* ── Inside the panel ───────────────────────────────────────────────────────── */

.auth__panel :deep(form) {
  display: flex;
  flex-direction: column;
  gap: 18px;
}

.auth__panel :deep(.retry-notice:not(:last-child)) {
  margin-bottom: 20px;
}

.auth__panel :deep(.auth-text) {
  margin: 0;
  color: var(--ordo-text-secondary);
  overflow-wrap: anywhere;
}

.auth__panel :deep(.auth-error) {
  margin: 0;
  font-size: 13px;
  color: var(--ordo-error);
}

.auth__panel :deep(.auth-pending) {
  animation: auth-appear 0s 0.3s both;
}

@keyframes auth-appear {
  from {
    visibility: hidden;
  }
}

.auth__panel :deep(a) {
  border-radius: var(--ordo-radius-sm);
  color: var(--ordo-accent);
  font-weight: 500;
  text-decoration: none;
}

.auth__panel :deep(a:hover) {
  text-decoration: underline;
}

.auth__panel :deep(a:focus-visible) {
  outline: 2px solid var(--ordo-accent);
  outline-offset: 2px;
}

.auth__footer {
  margin-top: 24px;
  padding-top: 20px;
  border-top: 1px solid var(--ordo-border-light);
  font-size: 13px;
  color: var(--ordo-text-secondary);
}
</style>
