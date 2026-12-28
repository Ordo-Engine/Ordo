<script setup lang="ts">
import { onMounted, onBeforeUnmount, computed, provide, ref } from 'vue';
import { useRouter } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { useAuthStore } from '@/stores/auth';
import { usePreferencesStore } from '@/stores/preferences';
import { useProjectStore } from '@/stores/project';
import { LOCALE_KEY, type Lang } from '@ordo-engine/editor-vue';
import CommandPalette from '@/components/CommandPalette.vue';

const auth = useAuthStore();
const projectStore = useProjectStore();
// Keeps following the system theme on every page, not only once Settings was opened.
usePreferencesStore();
const { t, locale } = useI18n();

// The first navigation waits for the workspace, so say that it is loading.
const ready = ref(false);
void useRouter()
  .isReady()
  .finally(() => (ready.value = true));

// Warn before a browser refresh / tab-close / navigation-away wipes unsaved
// rule edits — open drafts live only in memory (Pinia), so a reload loses them.
function guardUnsavedTabs(e: BeforeUnloadEvent) {
  if (projectStore.openTabs.some((t) => t.dirty)) {
    e.preventDefault();
    // Legacy browsers require returnValue to be set to trigger the prompt.
    e.returnValue = '';
  }
}

// Bridge Studio's vue-i18n locale to the editor component's LOCALE_KEY.
const editorLocale = computed<Lang>({
  get: () => {
    const v = locale.value;
    if (v === 'en' || v === 'zh-CN' || v === 'zh-TW') return v;
    return 'en';
  },
  set: (v) => {
    locale.value = v;
  },
});
provide(LOCALE_KEY, editorLocale);

onMounted(async () => {
  window.addEventListener('beforeunload', guardUnsavedTabs);
  // Restore user info if a token exists
  if (auth.token && !auth.user) {
    await auth.fetchMe();
  }
});

onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', guardUnsavedTabs);
});
</script>

<template>
  <div v-if="!ready" class="app-boot" role="status">
    <t-loading size="small" :text="t('common.loading')" :delay="300" />
  </div>
  <router-view />
  <CommandPalette />
</template>

<style scoped>
.app-boot {
  position: fixed;
  inset: 0;
  display: grid;
  place-items: center;
  background: var(--ordo-bg-app);
}
</style>
