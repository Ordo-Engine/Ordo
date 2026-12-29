<script setup lang="ts">
import { ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { DialogPlugin, MessagePlugin } from 'tdesign-vue-next';
import type { Invitation } from '@/api/types';
import { useOrgStore } from '@/stores/org';
import { formatDateTime } from '@/utils/date';

const props = defineProps<{ orgId: string }>();
/** Carries the token of the new link. */
const emit = defineEmits<{ renewed: [token: string] }>();
const orgStore = useOrgStore();
const { t, locale } = useI18n();

const renewing = ref<string | null>(null);

async function failed(error: any) {
  MessagePlugin.error(error.message);
  // Accepted or withdrawn in the meantime.
  if (error.code === 'invitation.not_pending') {
    await orgStore.fetchInvitations(props.orgId).catch(() => {});
  }
}

async function renew(invitation: Invitation) {
  renewing.value = invitation.id;
  try {
    emit('renewed', await orgStore.renewInvitation(props.orgId, invitation.id));
  } catch (error) {
    await failed(error);
  } finally {
    renewing.value = null;
  }
}

function revoke(invitation: Invitation) {
  const dialog = DialogPlugin.confirm({
    header: t('member.revokeTitle'),
    body: t('member.revokeConfirm', { email: invitation.email }),
    confirmBtn: { content: t('member.revoke'), theme: 'danger' },
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      try {
        await orgStore.revokeInvitation(props.orgId, invitation.id);
        MessagePlugin.success(t('member.revoked'));
      } catch (error) {
        await failed(error);
      }
      dialog.hide();
    },
  });
}
</script>

<template>
  <section class="pending">
    <h3>{{ t('member.pending') }}</h3>
    <ul>
      <li v-for="invitation in orgStore.invitations" :key="invitation.id">
        <span class="pending__email">{{ invitation.email }}</span>
        <span class="pending__role">{{
          invitation.role[0].toUpperCase() + invitation.role.slice(1)
        }}</span>
        <span class="pending__until">
          <template v-if="invitation.usable">{{
            t('member.expiresAt', { time: formatDateTime(invitation.expires_at, locale) })
          }}</template>
          <t-tag v-else size="small" theme="warning" variant="light">
            {{ t('member.unusable') }}
          </t-tag>
        </span>
        <span class="pending__actions">
          <t-button
            variant="text"
            theme="primary"
            size="small"
            :loading="renewing === invitation.id"
            @click="renew(invitation)"
          >
            {{ t('member.renew') }}
          </t-button>
          <t-button variant="text" theme="danger" size="small" @click="revoke(invitation)">
            {{ t('member.revoke') }}
          </t-button>
        </span>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.pending {
  margin-top: 32px;
}

.pending h3 {
  margin: 0 0 12px;
  font-size: 15px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.pending ul {
  margin: 0;
  padding: 0;
  list-style: none;
  background: var(--ordo-bg-panel);
  font-size: 13px;
}

.pending li {
  padding: 10px 16px;
  display: grid;
  grid-template-columns: minmax(0, 1fr) 80px 180px auto;
  align-items: center;
  gap: 4px 16px;
  border-bottom: 1px solid var(--ordo-border-light);
}

.pending__email {
  color: var(--ordo-text-primary);
  overflow-wrap: anywhere;
}

.pending__role,
.pending__until {
  color: var(--ordo-text-secondary);
}

.pending__actions {
  white-space: nowrap;
}

@media (max-width: 760px) {
  .pending li {
    grid-template-columns: auto 1fr;
  }

  .pending__email,
  .pending__actions {
    grid-column: 1 / -1;
  }

  /* In line with the text above, which has no padding of its own. */
  .pending__actions {
    margin-left: -8px;
  }
}
</style>
