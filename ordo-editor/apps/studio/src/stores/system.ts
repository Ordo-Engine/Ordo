import { defineStore } from 'pinia';
import { ref, computed } from 'vue';
import { systemApi } from '@/api/platform-client';
import type { SystemConfig } from '@/api/types';

export const useSystemStore = defineStore('system', () => {
  /** Null until the server has told us. Not knowing is not the same as "closed". */
  const config = ref<SystemConfig | null>(null);
  const loading = ref(false);
  /** The last read failed. `config` may still hold an earlier answer. */
  const failed = ref(false);

  const allowOrgCreation = computed(() => config.value?.allow_org_creation ?? false);
  const allowRegistration = computed(() => config.value?.allow_registration ?? false);
  const memberInvitations = computed(() => config.value?.member_invitations ?? false);

  /** Asks every time: a new system closes both once it has its first account and organization. */
  async function fetchConfig() {
    loading.value = true;
    try {
      config.value = await systemApi.getConfig();
      failed.value = false;
    } catch {
      failed.value = true;
    } finally {
      loading.value = false;
    }
  }

  return {
    config,
    loading,
    failed,
    allowOrgCreation,
    allowRegistration,
    memberInvitations,
    fetchConfig,
  };
});
