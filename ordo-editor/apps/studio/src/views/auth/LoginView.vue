<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { useRouter, useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { useAuthStore } from '@/stores/auth';
import { useSystemStore } from '@/stores/system';
import { MessagePlugin } from 'tdesign-vue-next';
import platformLogo from '@/assets/platform-logo.png';

const router = useRouter();
const route = useRoute();
const auth = useAuthStore();
const systemStore = useSystemStore();
const { t } = useI18n();

const email = ref('');
const password = ref('');
const loading = ref(false);

onMounted(() => {
  systemStore.fetchConfig();
});

async function handleLogin() {
  if (!email.value || !password.value) return;
  loading.value = true;
  try {
    await auth.login(email.value, password.value);
    const redirect = (route.query.redirect as string) || '/';
    router.push(redirect);
  } catch (e: any) {
    MessagePlugin.error(e.message || t('auth.loginFailed'));
  } finally {
    loading.value = false;
  }
}
</script>

<template>
  <div class="auth-page">
    <!-- Left brand area -->
    <div class="brand-area">
      <div class="brand-logo">
        <img :src="platformLogo" alt="Ordo" class="brand-logo-img" />
        <span class="brand-name">Ordo</span>
      </div>

      <div class="brand-copy">
        <h1 class="brand-headline">{{ t('auth.subtitle') }}</h1>
        <p class="brand-tagline">{{ t('auth.tagline') }}</p>
      </div>

      <ul class="brand-features">
        <li>
          <svg class="feat-check" viewBox="0 0 16 16" fill="none">
            <circle cx="8" cy="8" r="8" fill="var(--ordo-success-bg)" />
            <path
              d="M4.5 8l2.5 2.5 4.5-4.5"
              stroke="var(--ordo-success)"
              stroke-width="1.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
          {{ t('auth.feature1') }}
        </li>
        <li>
          <svg class="feat-check" viewBox="0 0 16 16" fill="none">
            <circle cx="8" cy="8" r="8" fill="var(--ordo-success-bg)" />
            <path
              d="M4.5 8l2.5 2.5 4.5-4.5"
              stroke="var(--ordo-success)"
              stroke-width="1.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
          {{ t('auth.feature2') }}
        </li>
        <li>
          <svg class="feat-check" viewBox="0 0 16 16" fill="none">
            <circle cx="8" cy="8" r="8" fill="var(--ordo-success-bg)" />
            <path
              d="M4.5 8l2.5 2.5 4.5-4.5"
              stroke="var(--ordo-success)"
              stroke-width="1.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
          {{ t('auth.feature3') }}
        </li>
      </ul>
    </div>

    <!-- Right: floating form card -->
    <div class="form-card">
      <div class="form-header">
        <h2 class="form-title">{{ t('auth.loginBtn') }}</h2>
      </div>

      <div class="form-fields">
        <div class="field">
          <label class="field-label">{{ t('auth.emailLabel') }}</label>
          <t-input
            v-model="email"
            placeholder="you@company.com"
            type="email"
            autocomplete="email"
            size="large"
            clearable
          />
        </div>

        <div class="field">
          <label class="field-label">{{ t('auth.passwordLabel') }}</label>
          <t-input
            v-model="password"
            :placeholder="t('auth.passwordPlaceholder')"
            type="password"
            autocomplete="current-password"
            size="large"
            @keyup.enter="handleLogin"
          />
        </div>

        <t-button
          theme="primary"
          block
          size="large"
          :loading="loading"
          class="submit-btn"
          @click="handleLogin"
        >
          {{ t('auth.loginBtn') }}
        </t-button>
      </div>

      <div v-if="systemStore.allowRegistration" class="form-footer">
        {{ t('auth.noAccount') }}
        <router-link to="/register" class="form-link">{{ t('auth.registerLink') }}</router-link>
      </div>
    </div>
  </div>
</template>

<style scoped>
.auth-page {
  min-height: 100vh;
  background: var(--ordo-sidebar-bg);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 48px 64px;
  gap: 80px;
}

/* ── Left brand area ──────────────────────────────────────────────────────── */
.brand-area {
  flex: 1;
  max-width: 460px;
  display: flex;
  flex-direction: column;
  gap: 36px;
}

.brand-logo {
  display: flex;
  align-items: center;
  gap: 10px;
}

.brand-logo-img {
  width: 32px;
  height: 32px;
  object-fit: contain;
}

.brand-name {
  font-size: 20px;
  font-weight: 700;
  color: var(--ordo-text-primary);
  letter-spacing: -0.3px;
}

.brand-copy {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.brand-headline {
  font-size: 32px;
  font-weight: 700;
  color: var(--ordo-text-primary);
  line-height: 1.2;
  margin: 0;
}

.brand-tagline {
  font-size: 15px;
  color: var(--ordo-text-secondary);
  line-height: 1.7;
  margin: 0;
}

.brand-features {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.brand-features li {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 14px;
  color: var(--ordo-text-primary);
  line-height: 1.5;
}

.feat-check {
  width: 16px;
  height: 16px;
  flex-shrink: 0;
}

/* ── Right form card ──────────────────────────────────────────────────────── */
.form-card {
  width: 400px;
  flex-shrink: 0;
  background: var(--ordo-bg-panel);
  border-radius: var(--ordo-radius-xl);
  border: 1px solid var(--ordo-topbar-border);
  padding: 40px;
  display: flex;
  flex-direction: column;
  gap: 28px;
}

.form-header {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.form-title {
  font-size: 22px;
  font-weight: 700;
  color: var(--ordo-text-primary);
  margin: 0;
}

.form-sub {
  font-size: 13px;
  color: var(--ordo-text-secondary);
  margin: 0;
}

.form-fields {
  display: flex;
  flex-direction: column;
  gap: 18px;
}

.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.field-label {
  font-size: 13px;
  font-weight: 500;
  color: var(--ordo-text-primary);
}

.submit-btn {
  margin-top: 6px;
}

.form-footer {
  text-align: center;
  font-size: 13px;
  color: var(--ordo-text-secondary);
  padding-top: 4px;
  border-top: 1px solid var(--ordo-border-light);
}

.form-link {
  color: var(--ordo-accent);
  text-decoration: none;
  font-weight: 500;
  margin-left: 4px;
}

.form-link:hover {
  text-decoration: underline;
}

/* ── Responsive ─────────────────────────────────────────────────────────── */
@media (max-width: 860px) {
  .auth-page {
    flex-direction: column;
    padding: 40px 24px;
    gap: 40px;
    justify-content: flex-start;
    padding-top: 60px;
  }

  .brand-area {
    max-width: 100%;
    gap: 16px;
  }

  .brand-headline {
    font-size: 24px;
  }

  .brand-features {
    display: none;
  }

  .form-card {
    width: 100%;
    max-width: 420px;
    padding: 32px 28px;
  }
}
</style>
