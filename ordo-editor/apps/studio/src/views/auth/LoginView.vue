<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { UnreachableError } from '@/api/connection';
import { FormField, RetryNotice } from '@/components/ui';
import { useAuthStore } from '@/stores/auth';
import { useSystemStore } from '@/stores/system';
import { readRedirect } from '@/utils/return-to';
import AuthLayout from './AuthLayout.vue';
import { useEnterStudio } from './enter-studio';

const route = useRoute();
const auth = useAuthStore();
const system = useSystemStore();
const enter = useEnterStudio();
const { t } = useI18n();

const email = ref('');
const password = ref('');
const submitting = ref(false);
const refused = ref(0);
const entering = ref(false);
const errors = reactive({ email: '', password: '', form: '' });
const emailField = ref<InstanceType<typeof FormField> | null>(null);
const passwordField = ref<InstanceType<typeof FormField> | null>(null);

onMounted(() => {
  emailField.value?.focus();
  void system.fetchConfig();
});

async function submit() {
  if (submitting.value) return;
  errors.email = email.value.trim() ? '' : 'auth.emailRequired';
  errors.password = password.value ? '' : 'auth.passwordRequired';
  errors.form = '';
  if (errors.email) return emailField.value?.focus();
  if (errors.password) return passwordField.value?.focus();

  submitting.value = true;
  try {
    await auth.login(email.value.trim(), password.value);
    entering.value = true;
    await enter(readRedirect(route.query));
  } catch (error: any) {
    if (error instanceof UnreachableError) {
      system.failed = true;
    } else if (error.code === 'auth.invalid_credentials') {
      errors.password = 'auth.invalidCredentials';
      refused.value++;
      passwordField.value?.focus();
    } else {
      errors.form = error.message || t('auth.loginFailed');
    }
  } finally {
    submitting.value = false;
    entering.value = false;
  }
}
</script>

<template>
  <AuthLayout :title="t('auth.loginTitle')" :refused="refused" :happy="entering">
    <RetryNotice v-if="system.failed" :retrying="system.loading" @retry="system.fetchConfig" />

    <form novalidate @submit.prevent="submit">
      <FormField
        ref="emailField"
        v-model="email"
        name="email"
        type="email"
        autocomplete="username"
        :label="t('auth.emailLabel')"
        :error="errors.email && t(errors.email)"
        @update:model-value="errors.email = ''"
      />
      <FormField
        ref="passwordField"
        v-model="password"
        name="password"
        type="password"
        autocomplete="current-password"
        :label="t('auth.passwordLabel')"
        :error="errors.password && t(errors.password)"
        @update:model-value="errors.password = ''"
      />
      <p v-if="errors.form" class="auth-error" role="alert">{{ errors.form }}</p>
      <t-button type="submit" theme="primary" size="large" block :loading="submitting">
        {{ t('auth.loginBtn') }}
      </t-button>
    </form>

    <template v-if="system.config || !system.failed" #footer>
      <template v-if="system.allowRegistration">
        {{ t('auth.noAccount') }}
        <router-link :to="{ name: 'register', query: route.query }">{{
          t('auth.createAccount')
        }}</router-link>
      </template>
      <template v-else-if="system.config">{{
        t(system.memberInvitations ? 'auth.registrationInviteLine' : 'auth.registrationClosedLine')
      }}</template>
      <span v-else class="auth-pending" role="status">{{ t('auth.checkingRegistration') }}</span>
    </template>
  </AuthLayout>
</template>
