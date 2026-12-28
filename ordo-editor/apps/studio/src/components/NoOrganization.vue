<script setup lang="ts">
/** The first thing to do for somebody who isn't in any organization yet. */
import { onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { MessagePlugin } from 'tdesign-vue-next';
import { UnreachableError } from '@/api/connection';
import { FormField, RetryNotice } from '@/components/ui';
import { useAuthStore } from '@/stores/auth';
import { useOrgStore } from '@/stores/org';
import { useSystemStore } from '@/stores/system';

const router = useRouter();
const auth = useAuthStore();
const orgStore = useOrgStore();
const system = useSystemStore();
const { t } = useI18n();

const name = ref('');
const error = ref('');
const creating = ref(false);
const field = ref<InstanceType<typeof FormField> | null>(null);

onMounted(() => void system.fetchConfig());

async function create() {
  if (creating.value) return;
  if (!name.value.trim()) {
    error.value = t('org.nameRequired');
    field.value?.focus();
    return;
  }
  creating.value = true;
  try {
    const org = await orgStore.createOrg(name.value.trim());
    MessagePlugin.success(t('org.createSuccess'));
    await router.push(`/orgs/${org.id}/projects`);
  } catch (e: any) {
    // The app's own message covers a lost server.
    if (!(e instanceof UnreachableError)) error.value = e.message;
    if (e.status === 403) void system.fetchConfig();
  } finally {
    creating.value = false;
  }
}

async function checkAgain() {
  try {
    await orgStore.fetchOrgs();
    if (!orgStore.orgs.length) MessagePlugin.info(t('org.stillNone'));
  } catch (e: any) {
    if (!(e instanceof UnreachableError)) MessagePlugin.error(e.message);
  }
}
</script>

<template>
  <section class="no-org" aria-labelledby="no-org-title">
    <h2 id="no-org-title">
      {{ t(system.allowOrgCreation ? 'org.createBtn' : 'org.emptyTitle') }}
    </h2>
    <RetryNotice v-if="system.failed" :retrying="system.loading" @retry="system.fetchConfig" />
    <form v-if="system.allowOrgCreation" novalidate @submit.prevent="create">
      <FormField
        ref="field"
        v-model="name"
        name="organization"
        autocomplete="organization"
        :label="t('org.nameLabel')"
        :error="error"
        @update:model-value="error = ''"
      />
      <t-button type="submit" theme="primary" :loading="creating">{{
        t('common.create')
      }}</t-button>
    </form>
    <p v-if="system.config">
      {{
        t(system.allowOrgCreation ? 'org.joinInstead' : 'org.askToJoin', {
          email: auth.user?.email ?? '',
        })
      }}
    </p>
    <t-button
      v-if="system.config && !system.allowOrgCreation"
      variant="outline"
      @click="checkAgain"
      >{{ t('org.checkAgain') }}</t-button
    >
  </section>
</template>

<style scoped>
.no-org {
  width: 100%;
  max-width: 440px;
  margin: 8vh auto 0;
  padding: 28px 32px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-panel);
}

.no-org h2 {
  margin: 0 0 20px;
  font-size: 18px;
  font-weight: 600;
}

.no-org form {
  margin-bottom: 20px;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 16px;
}

.no-org form > .form-field {
  width: 100%;
}

.no-org p {
  margin: 0;
  font-size: 13px;
  color: var(--ordo-text-secondary);
  overflow-wrap: anywhere;
}

.no-org p + .t-button {
  margin-top: 16px;
}

@media (max-width: 480px) {
  .no-org {
    margin-top: 0;
    padding: 24px 20px;
  }
}
</style>
