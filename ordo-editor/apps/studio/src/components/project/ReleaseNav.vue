<script setup lang="ts">
import { computed } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';

const route = useRoute();
const { t } = useI18n();

const orgId = computed(() => route.params.orgId as string);
const projectId = computed(() => route.params.projectId as string);
const base = computed(() => `/orgs/${orgId.value}/projects/${projectId.value}/releases`);

const tabs = computed(() => [
  {
    key: 'overview',
    label: t('releaseCenter.navOverview'),
    to: `${base.value}`,
    active: route.path === `${base.value}`,
  },
  {
    key: 'requests',
    label: t('releaseCenter.navRequests'),
    to: `${base.value}/requests`,
    active: route.path.includes('/releases/requests'),
  },
  {
    key: 'policies',
    label: t('releaseCenter.navPolicies'),
    to: `${base.value}/policies`,
    active: route.path.endsWith('/releases/policies'),
  },
  {
    key: 'history',
    label: t('releaseCenter.navHistory'),
    to: `${base.value}/history`,
    active: route.path.endsWith('/releases/history') || route.path.endsWith('/deployments'),
  },
]);
</script>

<template>
  <nav class="release-nav">
    <RouterLink
      v-for="tab in tabs"
      :key="tab.key"
      :to="tab.to"
      class="release-nav__link"
      :class="{ 'is-active': tab.active }"
      :aria-current="tab.active ? 'page' : undefined"
    >
      {{ tab.label }}
    </RouterLink>
  </nav>
</template>

<style scoped>
.release-nav {
  margin-bottom: 16px;
  display: flex;
  gap: 20px;
  border-bottom: 1px solid var(--ordo-border-color);
  overflow-x: auto;
}

.release-nav__link {
  padding: 6px 0 8px;
  border-bottom: 2px solid transparent;
  font-size: 13px;
  color: var(--ordo-text-secondary);
  text-decoration: none;
  white-space: nowrap;
}

.release-nav__link:hover {
  color: var(--ordo-text-primary);
}

.release-nav__link.is-active {
  border-bottom-color: var(--ordo-accent);
  color: var(--ordo-accent);
  font-weight: 600;
}
</style>
