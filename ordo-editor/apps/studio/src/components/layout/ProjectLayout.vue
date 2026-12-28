<script setup lang="ts">
import { computed, onMounted, watch } from 'vue';
import { useRoute } from 'vue-router';
import { useProjectStore } from '@/stores/project';
import { useCatalogStore } from '@/stores/catalog';

const route = useRoute();
const projectStore = useProjectStore();
const catalogStore = useCatalogStore();

const projectId = computed(() => route.params.projectId as string);

// The editor owns its open tabs and per-tab view mode; switching rulesets only
// changes the URL param, so keep one editor instance across editor routes.
const childKey = computed(() =>
  route.name === 'editor' || route.name === 'editor-ruleset' ? 'editor' : route.path
);

// Load catalog when project changes
async function loadProject(pid: string) {
  if (!pid) return;
  // Ensure project is selected in store
  const existing = projectStore.projects.find((p) => p.id === pid);
  if (existing && (!projectStore.currentProject || projectStore.currentProject.id !== pid)) {
    await projectStore.selectProject(existing);
  }
  await catalogStore.fetchAll(pid);
}

onMounted(() => loadProject(projectId.value));
watch(projectId, (pid) => {
  if (pid) loadProject(pid);
});
</script>

<template>
  <div class="project-layout">
    <!-- Routed child view -->
    <div class="project-body">
      <RouterView v-slot="{ Component }">
        <Transition name="page-fade" mode="out-in">
          <component :is="Component" :key="childKey" />
        </Transition>
      </RouterView>
    </div>
  </div>
</template>

<style scoped>
.project-layout {
  display: flex;
  flex-direction: column;
  height: 100%;
  overflow: hidden;
}

.project-body {
  flex: 1;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}
</style>
