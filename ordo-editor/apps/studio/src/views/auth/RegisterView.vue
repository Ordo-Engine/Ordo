<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref, watch } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { UnreachableError } from '@/api/connection';
import { FormField, RetryNotice } from '@/components/ui';
import { useAuthStore } from '@/stores/auth';
import { useSystemStore } from '@/stores/system';
import AuthLayout from './AuthLayout.vue';
import { useEnterStudio } from './enter-studio';

type Field = 'name' | 'email' | 'password' | 'confirm';

const route = useRoute();
const auth = useAuthStore();
const system = useSystemStore();
const enter = useEnterStudio();
const { t } = useI18n();

const form = reactive({ name: '', email: '', password: '', confirm: '' });
const errors = reactive({ name: '', email: '', password: '', confirm: '' });
const formError = ref('');
const submitting = ref(false);
const refused = ref(0);
const entering = ref(false);
const closed = computed(() => !!system.config && !system.allowRegistration);

const FIELDS: { name: Field; type?: 'email' | 'password'; autocomplete: string }[] = [
  { name: 'name', autocomplete: 'name' },
  { name: 'email', type: 'email', autocomplete: 'username' },
  { name: 'password', type: 'password', autocomplete: 'new-password' },
  { name: 'confirm', type: 'password', autocomplete: 'new-password' },
];
const LABELS: Record<Field, string> = {
  name: 'auth.displayNameLabel',
  email: 'auth.emailLabel',
  password: 'auth.passwordLabel',
  confirm: 'auth.confirmPasswordLabel',
};
const fields = ref<InstanceType<typeof FormField>[]>([]);

function focus(name: Field) {
  fields.value[FIELDS.findIndex((field) => field.name === name)]?.focus();
}

onMounted(() => void system.fetchConfig());
watch(
  () => system.allowRegistration,
  async (open) => {
    if (!open) return;
    await nextTick();
    focus('name');
  },
  { immediate: true }
);

function check() {
  errors.name = form.name.trim() ? '' : 'auth.nameRequired';
  errors.email = !form.email.trim()
    ? 'auth.emailRequired'
    : /^\S+@\S+$/.test(form.email.trim())
      ? ''
      : 'auth.emailInvalid';
  errors.password = !form.password
    ? 'auth.passwordRequired'
    : form.password.length < 8
      ? 'auth.passwordTooShort'
      : '';
  errors.confirm = form.confirm === form.password ? '' : 'auth.passwordMismatch';
  return FIELDS.find((field) => errors[field.name])?.name;
}

async function submit() {
  if (submitting.value) return;
  formError.value = '';
  const wrong = check();
  if (wrong) {
    refused.value++;
    return focus(wrong);
  }

  submitting.value = true;
  try {
    await auth.register(form.email.trim(), form.password, form.name.trim());
    entering.value = true;
    await enter('/');
  } catch (error: any) {
    if (error instanceof UnreachableError) {
      system.failed = true;
    } else if (error.code === 'auth.email_already_registered') {
      errors.email = 'auth.emailTaken';
      focus('email');
    } else {
      // Closed since the page was opened: show that instead of the form.
      if (error.code === 'auth.registration_disabled') await system.fetchConfig();
      formError.value = error.message || t('auth.registerFailed');
    }
  } finally {
    submitting.value = false;
    entering.value = false;
  }
}
</script>

<template>
  <AuthLayout
    :title="t(closed ? 'auth.registrationDisabled' : 'auth.createAccount')"
    :refused="refused"
    :happy="entering"
  >
    <RetryNotice v-if="system.failed" :retrying="system.loading" @retry="system.fetchConfig" />

    <form v-if="system.allowRegistration" novalidate @submit.prevent="submit">
      <FormField
        v-for="field in FIELDS"
        :key="field.name"
        ref="fields"
        v-model="form[field.name]"
        v-bind="field"
        :label="t(LABELS[field.name])"
        :hint="field.name === 'password' ? t('auth.passwordHint') : undefined"
        :error="errors[field.name] && t(errors[field.name])"
        @update:model-value="errors[field.name] = ''"
      />
      <p v-if="formError" class="auth-error" role="alert">{{ formError }}</p>
      <t-button type="submit" theme="primary" size="large" block :loading="submitting">
        {{ t('auth.registerBtn') }}
      </t-button>
    </form>
    <p v-else-if="closed" class="auth-text">{{ t('auth.registrationDisabledDesc') }}</p>
    <p v-else-if="!system.failed" class="auth-text auth-pending" role="status">
      {{ t('auth.checkingRegistration') }}
    </p>

    <template #footer>
      <template v-if="!closed">{{ t('auth.hasAccount') }}&nbsp;</template>
      <router-link :to="{ name: 'login', query: route.query }">{{
        t(closed ? 'auth.backToLogin' : 'auth.loginLink')
      }}</router-link>
    </template>
  </AuthLayout>
</template>
