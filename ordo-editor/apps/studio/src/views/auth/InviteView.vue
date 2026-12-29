<script setup lang="ts">
/** Where an invitation link leads: with a new account, or with the one there is. */
import { computed, nextTick, reactive, ref, watch, watchEffect } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { invitationApi } from '@/api/platform-client';
import type { InvitationPreview } from '@/api/types';
import { FormField, RetryNotice } from '@/components/ui';
import { useAuthStore } from '@/stores/auth';
import { useSystemStore } from '@/stores/system';
import AuthLayout from './AuthLayout.vue';
import { useEnterStudio } from './enter-studio';
import { checkNewAccount } from './new-account';

const PROBLEMS = ['incomplete', 'unknown', 'used', 'revoked', 'expired'] as const;
type Problem = (typeof PROBLEMS)[number];
type Field = 'name' | 'password' | 'confirm';

const route = useRoute();
const auth = useAuthStore();
const system = useSystemStore();
const enter = useEnterStudio();
const { t } = useI18n();

const invitation = ref<InvitationPreview | null>(null);
const problem = ref<Problem | null>(null);
const loading = ref(false);
const submitting = ref(false);
const refused = ref(0);
const entering = ref(false);
const form = reactive({ name: '', password: '', confirm: '' });
const errors = reactive({ name: '', password: '', confirm: '', form: '' });
const inputs = ref<InstanceType<typeof FormField>[]>([]);

// Chats like to take the punctuation behind a link for a part of it.
const token = computed(() => /^#([\w-]{43})(?![\w-])/.exec(route.hash)?.[1] ?? null);

type Step = 'problem' | 'loading' | 'signIn' | 'create' | 'join' | 'mismatch';
function currentStep(): Step {
  if (problem.value) return 'problem';
  if (!invitation.value) return 'loading';
  if (!auth.isLoggedIn) return invitation.value.has_account ? 'signIn' : 'create';
  return auth.user?.email.toLowerCase() === invitation.value.email ? 'join' : 'mismatch';
}
const step = ref<Step>('loading');
// Submitting signs in, which must not swap the form on the way out.
watchEffect(() => {
  if (!submitting.value) step.value = currentStep();
});

const FIELDS: { name: Field; type?: 'password'; autocomplete: string }[] = [
  { name: 'name', autocomplete: 'name' },
  { name: 'password', type: 'password', autocomplete: 'new-password' },
  { name: 'confirm', type: 'password', autocomplete: 'new-password' },
];
const fields = computed(() => {
  if (step.value === 'create') return FIELDS;
  return step.value === 'signIn' ? [{ ...FIELDS[1], autocomplete: 'current-password' }] : [];
});
const LABELS: Record<Field, string> = {
  name: 'auth.displayNameLabel',
  password: 'auth.passwordLabel',
  confirm: 'auth.confirmPasswordLabel',
};

const title = computed(() => {
  if (problem.value) return t(`invite.problem.${problem.value}`);
  return invitation.value
    ? t('invite.title', { org: invitation.value.org_name })
    : t('member.linkTitle');
});

function focus(name: Field) {
  inputs.value[fields.value.findIndex((field) => field.name === name)]?.focus();
}

/** Whether the error was about the invitation itself. */
function noteProblem(error: any): boolean {
  const found = PROBLEMS.find((name) => error.code === `invitation.${name}`);
  if (found) problem.value = found;
  return !!found;
}

async function load() {
  problem.value = token.value ? null : 'incomplete';
  invitation.value = null;
  if (!token.value) {
    system.failed = false;
    return;
  }
  loading.value = true;
  try {
    // Who is signed in decides what to show.
    if (auth.isLoggedIn && !auth.user) await auth.fetchMe();
    if (auth.isLoggedIn && !auth.user) throw new Error('No profile');
    invitation.value = await invitationApi.preview(token.value);
    system.failed = false;
  } catch (error) {
    // Not being able to ask says nothing about the link.
    system.failed = !noteProblem(error);
  } finally {
    loading.value = false;
  }
}
watch(token, load, { immediate: true });

watch(step, async () => {
  Object.assign(errors, { name: '', password: '', confirm: '' });
  form.password = form.confirm = '';
  await nextTick();
  if (fields.value.length) focus(fields.value[0].name);
});

function check(): Field | undefined {
  if (step.value === 'signIn') errors.password = form.password ? '' : 'auth.passwordRequired';
  if (step.value === 'create') Object.assign(errors, checkNewAccount(form));
  return fields.value.find((field) => errors[field.name])?.name;
}

/** Returns the organization to open. */
async function join(): Promise<string> {
  if (step.value === 'create') {
    return auth.registerInvited(token.value!, form.password, form.name.trim());
  }
  if (step.value === 'signIn') await auth.login(invitation.value!.email, form.password);
  return (await invitationApi.accept(auth.token!, token.value!)).org_id;
}

async function submit() {
  if (submitting.value) return;
  errors.form = '';
  const wrong = check();
  if (wrong) {
    refused.value++;
    return focus(wrong);
  }

  submitting.value = true;
  try {
    const orgId = await join();
    entering.value = true;
    await enter(`/orgs/${orgId}/projects`);
  } catch (error: any) {
    if (error.code === 'auth.invalid_credentials') {
      errors.password = 'auth.invalidCredentials';
      refused.value++;
      focus('password');
    } else if (error.code === 'auth.email_already_registered') {
      // Since the page was opened.
      await load();
      errors.form = t('auth.emailTaken');
    } else if (!noteProblem(error)) {
      errors.form = error.message || t('invite.failed');
    }
  } finally {
    submitting.value = false;
    entering.value = false;
  }
}
</script>

<template>
  <AuthLayout :title="title" :refused="refused" :happy="entering">
    <RetryNotice v-if="system.failed" :retrying="loading" @retry="load" />
    <p v-else-if="step === 'loading'" class="auth-text auth-pending" role="status">
      {{ t('invite.checking') }}
    </p>
    <p v-else-if="problem" class="auth-text">
      {{ t(`invite.next.${problem === 'used' && auth.isLoggedIn ? 'usedSignedIn' : problem}`) }}
    </p>

    <form v-else novalidate @submit.prevent="submit">
      <template v-if="step === 'mismatch'">
        <p class="auth-text">
          {{ t('invite.mismatch', { email: invitation?.email, current: auth.user?.email }) }}
        </p>
        <t-button type="button" theme="primary" size="large" block @click="auth.logout">
          {{ t('invite.switchAccount') }}
        </t-button>
      </template>
      <template v-else>
        <FormField
          :model-value="invitation?.email ?? ''"
          name="email"
          type="email"
          autocomplete="username"
          readonly
          :label="t('auth.emailLabel')"
        />
        <FormField
          v-for="field in fields"
          :key="`${step}-${field.name}`"
          ref="inputs"
          v-model="form[field.name]"
          v-bind="field"
          :label="t(LABELS[field.name])"
          :hint="
            step === 'create' && field.name === 'password' ? t('auth.passwordHint') : undefined
          "
          :error="errors[field.name] && t(errors[field.name])"
          @update:model-value="errors[field.name] = ''"
        />
        <p v-if="errors.form" class="auth-error" role="alert">{{ errors.form }}</p>
        <t-button type="submit" theme="primary" size="large" block :loading="submitting">
          {{ t(`invite.${step}`) }}
        </t-button>
      </template>
    </form>

    <template v-if="problem || step === 'mismatch'" #footer>
      <router-link v-if="auth.isLoggedIn" to="/">{{
        t(problem ? 'invite.open' : 'invite.stay')
      }}</router-link>
      <router-link v-else :to="{ name: 'login' }">{{ t('auth.backToLogin') }}</router-link>
    </template>
  </AuthLayout>
</template>
