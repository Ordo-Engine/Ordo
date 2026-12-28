<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { releaseApi } from '@/api/platform-client';
import type { ReleaseRequest, ReleaseRequestStatus } from '@/api/types';
import { StudioPageHeader } from '@/components/ui';
import ReleaseNav from '@/components/project/ReleaseNav.vue';
import LoadFailed from '@/components/release/LoadFailed.vue';
import ReleaseRequestList from '@/components/release/ReleaseRequestList.vue';
import { useRbacStore } from '@/stores/rbac';
import { useAuthStore } from '@/stores/auth';

const route = useRoute();
const { t } = useI18n();
const auth = useAuthStore();
const rbacStore = useRbacStore();
const orgId = route.params.orgId as string;
const projectId = route.params.projectId as string;

const FILTERS: Array<[string, ReleaseRequestStatus[]]> = [
  ['pending_approval', ['pending_approval']],
  ['approved', ['approved']],
  ['executing', ['executing']],
  ['completed', ['completed']],
  ['failed', ['failed', 'rollback_failed']],
  ['rejected', ['rejected']],
  ['rolled_back', ['rolled_back']],
];

const filter = ref('all');
const requests = ref<ReleaseRequest[]>([]);
const loading = ref(true);
const loadError = ref<string | null>(null);

const shown = computed(() => {
  const wanted = FILTERS.find(([name]) => name === filter.value)?.[1];
  return wanted ? requests.value.filter((r) => wanted.includes(r.status)) : requests.value;
});

async function load() {
  if (!auth.token) return;
  loading.value = true;
  loadError.value = null;
  try {
    // The roles are looked up by user, who may not be known yet after a reload.
    if (!auth.user) await auth.fetchMe();
    [requests.value] = await Promise.all([
      releaseApi.listRequests(auth.token, orgId, projectId),
      rbacStore.fetchRoles(orgId),
      rbacStore.fetchMyRoles(orgId),
    ]);
  } catch (e: any) {
    loadError.value = e.message || t('common.loadFailed');
  } finally {
    loading.value = false;
  }
}

onMounted(load);
</script>

<template>
  <div class="release-page">
    <StudioPageHeader :title="t('releaseCenter.title')">
      <template #actions>
        <RouterLink
          v-if="rbacStore.can('release:request.create')"
          v-slot="{ navigate }"
          custom
          :to="{ name: 'project-release-request-create', params: { orgId, projectId } }"
        >
          <t-button theme="primary" @click="navigate()">
            {{ t('releaseCenter.createRequest') }}
          </t-button>
        </RouterLink>
      </template>
    </StudioPageHeader>
    <ReleaseNav />

    <div class="filters">
      <t-radio-group v-model="filter" variant="default-filled">
        <t-radio-button value="all">{{ t('common.all') }}</t-radio-button>
        <t-radio-button v-for="[name] in FILTERS" :key="name" :value="name">
          {{ t(`releaseCenter.statusMap.${name}`) }}
        </t-radio-button>
      </t-radio-group>
    </div>

    <t-skeleton
      v-if="loading"
      theme="paragraph"
      animation="gradient"
      :row-col="[{ width: '30%' }, { width: '96%' }, { width: '80%' }]"
    />
    <LoadFailed v-else-if="loadError" :message="loadError" @retry="load" />
    <ReleaseRequestList v-else :requests="shown" />
  </div>
</template>

<style scoped>
.release-page {
  height: 100%;
  padding: 16px 20px 24px;
  overflow-y: auto;
}

.filters {
  margin-bottom: 12px;
  overflow-x: auto;
}

@media (max-width: 720px) {
  .release-page {
    padding: 12px;
  }
}
</style>
