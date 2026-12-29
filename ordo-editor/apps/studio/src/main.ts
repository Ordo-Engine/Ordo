import { createApp } from 'vue';
import { createPinia } from 'pinia';
import TDesign from 'tdesign-vue-next';
import { initWasm } from '@ordo-engine/editor-core';
import router, { wantedPath } from './router';
import App from './App.vue';
import { i18n } from './i18n';
import { setUnauthorizedHandler } from './api/platform-client';
import { useAuthStore } from './stores/auth';

// Styles
import 'tdesign-vue-next/es/style/index.css';
import './styles/main.css';

// Initialize the WASM module (single source of truth for studio↔engine conversion)
// before mounting, so the synchronous converter used by normalizeRuleset is ready.
// A failure here is non-fatal — the app still mounts.
async function bootstrap() {
  try {
    await initWasm();
  } catch (err) {
    console.error('[ordo] WASM init failed:', err);
  }

  document.documentElement.lang = (i18n.global.locale as any).value;

  const app = createApp(App);
  app.use(createPinia());
  app.use(router);
  app.use(TDesign);
  app.use(i18n);

  // When an authenticated request 401s (expired/revoked session), clear auth and
  // bounce to login with a redirect back — otherwise the app is stuck in a broken
  // shell, silently 401-looping, with no way to recover but a manual logout.
  const auth = useAuthStore();
  setUnauthorizedHandler(async () => {
    if (!auth.isLoggedIn) return;
    auth.logout();
    // While the first page loads there is no current route yet.
    await router.isReady();
    if (!router.currentRoute.value.meta.public) {
      router.replace({ name: 'login', query: { redirect: wantedPath } });
    }
  });

  app.mount('#app');
}

bootstrap();
