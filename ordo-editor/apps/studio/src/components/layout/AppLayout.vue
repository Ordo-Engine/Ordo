<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { connection, ping, UnreachableError } from '@/api/connection';
import { enterWorkspace } from '@/router';
import ConnectionLost from './ConnectionLost.vue';
import { useI18n } from 'vue-i18n';
import { MessagePlugin, DialogPlugin } from 'tdesign-vue-next';
import platformLogo from '@/assets/platform-logo.png';
import { useAuthStore } from '@/stores/auth';
import { useOrgStore } from '@/stores/org';
import { useProjectStore } from '@/stores/project';
import { useServerStore } from '@/stores/server';
import { useNotificationStore } from '@/stores/notification';
import { usePersistentNotificationStore } from '@/stores/persistentNotifications';
import { i18n, LOCALE_OPTIONS, setLocale, type Locale } from '@/i18n';

const router = useRouter();
const route = useRoute();
const auth = useAuthStore();
const orgStore = useOrgStore();
const projectStore = useProjectStore();
const serverStore = useServerStore();
const notifStore = useNotificationStore();
const persistentNotifStore = usePersistentNotificationStore();
const { t } = useI18n();

const currentLocale = computed(() => (i18n.global.locale as any).value as Locale);
const currentLocaleLabel = computed(
  () => LOCALE_OPTIONS.find((option) => option.value === currentLocale.value)?.label ?? 'EN'
);

const currentOrgId = computed(() => orgStore.currentOrg?.id ?? '');
const currentProjectId = computed(() =>
  typeof route.params.projectId === 'string' ? route.params.projectId : null
);

const currentProject = computed(() =>
  currentProjectId.value
    ? projectStore.projects.find((project) => project.id === currentProjectId.value) ?? null
    : projectStore.currentProject
);

// ── Topbar dropdown state ────────────────────────────────────────────────────

const projectPickerOpen = ref(false);
const orgSwitcherOpen = ref(false);
const healthOpen = ref(false);
const notifOpen = ref(false);
const orgSwitcherRef = ref<HTMLElement | null>(null);
const projectPickerRef = ref<HTMLElement | null>(null);
const healthRef = ref<HTMLElement | null>(null);
const notifRef = ref<HTMLElement | null>(null);
const showCreateOrg = ref(false);
const creatingOrg = ref(false);
const newOrgName = ref('');
const newOrgDesc = ref('');

function onDocumentClick(e: MouseEvent) {
  const target = e.target as Node;
  if (orgSwitcherRef.value && !orgSwitcherRef.value.contains(target)) orgSwitcherOpen.value = false;
  if (projectPickerRef.value && !projectPickerRef.value.contains(target))
    projectPickerOpen.value = false;
  if (healthRef.value && !healthRef.value.contains(target)) healthOpen.value = false;
  if (notifRef.value && !notifRef.value.contains(target)) notifOpen.value = false;
}

// ── Server health ────────────────────────────────────────────────────────────

const boundServer = computed(() => {
  if (!currentProject.value?.server_id) return null;
  return serverStore.getById(currentProject.value.server_id) ?? null;
});

const boundServerStatus = computed(() => boundServer.value?.status ?? 'default');

function statusTheme(status: string) {
  if (status === 'online') return 'success';
  if (status === 'degraded') return 'warning';
  if (status === 'default') return 'default';
  return 'danger';
}

// ── Project picker ───────────────────────────────────────────────────────────

const projectOptions = computed(() =>
  projectStore.projects.map((p) => ({
    id: p.id,
    name: p.name,
    active: p.id === currentProject.value?.id,
  }))
);

function switchProject(projectId: string) {
  projectPickerOpen.value = false;
  if (projectId === currentProjectId.value) return;
  const target = `/orgs/${currentOrgId.value}/projects/${projectId}/editor`;
  // Switching projects clears the current project's open tabs (see project
  // store's selectProject), so warn before discarding any unsaved edits.
  if (projectStore.openTabs.some((tab) => tab.dirty)) {
    const dlg = DialogPlugin.confirm({
      header: t('editor.closeConfirm'),
      body: t('shell.switchProjectDirtyBody'),
      confirmBtn: { content: t('shell.switchProjectDiscard'), theme: 'danger' },
      cancelBtn: t('common.cancel'),
      onConfirm: () => {
        dlg.hide();
        navigate(target);
      },
    });
    return;
  }
  navigate(target);
}

// ── Notifications ────────────────────────────────────────────────────────────

function formatNotifTime(date: Date) {
  const diff = Date.now() - date.getTime();
  if (diff < 60_000) return t('shell.justNow');
  if (diff < 3_600_000) return t('shell.minutesAgo', { n: Math.floor(diff / 60_000) });
  if (diff < 86_400_000) return t('shell.hoursAgo', { n: Math.floor(diff / 3_600_000) });
  return date.toLocaleDateString();
}

function notifIcon(type: string) {
  if (type === 'success') return 'check-circle';
  if (type === 'error') return 'close-circle';
  if (type === 'warning') return 'error-circle';
  return 'info-circle';
}

// ── Bell dropdown: merge server-backed inbox + transient toasts ───────────────
// The badge counts persistent notifications (release reviews/approvals, polled
// as a count) plus transient session toasts. The dropdown must therefore render
// both — otherwise a release-review notification lights the badge but the
// dropdown opens to "no notifications".

function persistentNotifTitle(type: string, payload: Record<string, unknown>) {
  const title = (payload.title as string) ?? '';
  if (type === 'release_review_requested')
    return t('notifications.types.releaseReviewRequested', { title });
  if (type === 'release_approved') return t('notifications.types.releaseApproved', { title });
  if (type === 'release_rejected') return t('notifications.types.releaseRejected', { title });
  return type;
}

function persistentNotifIcon(type: string) {
  if (type === 'release_approved') return 'check-circle';
  if (type === 'release_rejected') return 'close-circle';
  if (type === 'release_review_requested') return 'notification';
  return 'info-circle';
}

interface BellItem {
  id: string;
  icon: string;
  iconType: string;
  title: string;
  message?: string;
  time: Date;
  read: boolean;
  onClick?: () => void;
}

const bellItems = computed<BellItem[]>(() => {
  const persistent: BellItem[] = persistentNotifStore.notifications.map((n) => ({
    id: `p:${n.id}`,
    icon: persistentNotifIcon(n.type),
    iconType:
      n.type === 'release_approved' ? 'success' : n.type === 'release_rejected' ? 'error' : 'info',
    title: persistentNotifTitle(n.type, n.payload),
    time: new Date(n.created_at),
    read: !!n.read_at,
    onClick: () => {
      const pid = n.payload.project_id as string | undefined;
      if (!n.ref_id || !pid || !currentOrgId.value) return;
      notifOpen.value = false;
      if (!n.read_at) void persistentNotifStore.markRead(currentOrgId.value, n.id);
      navigate(`/orgs/${currentOrgId.value}/projects/${pid}/releases`);
    },
  }));
  const transient: BellItem[] = notifStore.notifications.map((n) => ({
    id: `t:${n.id}`,
    icon: notifIcon(n.type),
    iconType: n.type,
    title: n.title,
    message: n.message,
    time: n.timestamp,
    read: n.read,
  }));
  return [...persistent, ...transient].sort((a, b) => b.time.getTime() - a.time.getTime());
});

const bellUnread = computed(() => persistentNotifStore.unreadCount + notifStore.unreadCount);

function toggleNotif() {
  notifOpen.value = !notifOpen.value;
  // Populate the server-backed list on open (polling only keeps the count).
  if (notifOpen.value && currentOrgId.value) {
    void persistentNotifStore.fetchNotifications(currentOrgId.value, false).catch(() => {});
  }
}

async function handleBellMarkAllRead() {
  notifStore.markAllRead();
  if (currentOrgId.value) await persistentNotifStore.markAllRead(currentOrgId.value);
}

// ── Routed view key ──────────────────────────────────────────────────────────
// Keyed by the matched top-level record with its params filled in, so a query
// change or a move between a project's tabs keeps the project layout mounted
// (and keeps dialogs opened from ?create=1 style links alive).
const viewKey = computed(() => {
  const record = route.matched[1];
  if (!record) return route.path;
  return record.path.replace(/:(\w+)/g, (_, key: string) => String(route.params[key] ?? ''));
});

// ── Nav items ────────────────────────────────────────────────────────────────
// One bar for both levels: inside a project it shows the project's own work
// (rules, tests, versions, releases first), outside it shows workspace pages.

interface NavEntry {
  value: string;
  label: string;
  to?: string;
  active: boolean;
  children?: { label: string; to: string; active: boolean }[];
}

const NAV_ICONS: Record<string, string> = {
  editor: 'file-code',
  tests: 'task-checked',
  versions: 'history',
  releases: 'cloud-upload',
  data: 'data',
  runtime: 'server',
  settings: 'setting',
  dashboard: 'dashboard-1',
  projects: 'layers',
  members: 'usergroup',
  roles: 'secured',
  servers: 'internet',
  orgSettings: 'setting-1',
};

const navOpen = ref(false);
watch(
  () => route.fullPath,
  () => (navOpen.value = false)
);

const navItems = computed<NavEntry[]>(() => {
  const path = route.path;
  if (currentProjectId.value) {
    const base = `/orgs/${route.params.orgId}/projects/${currentProjectId.value}`;
    const leaf = (value: string, label: string, sub: string): NavEntry => ({
      value,
      label,
      to: base + sub,
      active: path.startsWith(base + sub),
    });
    const group = (value: string, label: string, items: [string, string][]): NavEntry => {
      const children = items.map(([text, sub]) => ({
        label: text,
        to: base + sub,
        active: path.startsWith(base + sub),
      }));
      return { value, label, children, active: children.some((c) => c.active) };
    };
    const releases = leaf('releases', t('projectNav.releases'), '/releases');
    return [
      leaf('editor', t('projectNav.rules'), '/editor'),
      leaf('tests', t('projectNav.tests'), '/tests'),
      leaf('versions', t('projectNav.versions'), '/versions'),
      { ...releases, active: releases.active || path.endsWith('/deployments') },
      group('data', t('workbench.navData'), [
        [t('projectNav.facts'), '/facts'],
        [t('projectNav.concepts'), '/concepts'],
        [t('projectNav.contracts'), '/contracts'],
      ]),
      group('runtime', t('workbench.navRuntime'), [
        [t('projectNav.environments'), '/environments'],
        [t('projectNav.instances'), '/instances'],
        [t('projectNav.analytics'), '/analytics'],
        [t('projectNav.integrate'), '/integrate'],
      ]),
      leaf('settings', t('projectNav.settings'), '/settings'),
    ];
  }

  const org = currentOrgId.value ? `/orgs/${currentOrgId.value}` : '';
  const item = (value: string, label: string, to: string): NavEntry => ({
    value,
    label,
    to,
    active: path === to || path.startsWith(to + '/'),
  });
  return [
    item('dashboard', t('nav.dashboard'), '/dashboard'),
    item('projects', t('nav.projects'), org ? `${org}/projects` : '/orgs'),
    ...(org
      ? [
          item('members', t('nav.members'), `${org}/members`),
          item('roles', t('nav.roles'), `${org}/roles`),
          item('servers', t('settings.serverRegistry.title'), `${org}/servers`),
          item('orgSettings', t('nav.orgSettings'), `${org}/settings`),
        ]
      : []),
  ];
});

const activeNavLabel = computed(() => {
  const active = navItems.value.find((item) => item.active);
  return active?.children?.find((c) => c.active)?.label ?? active?.label ?? t('workbench.menu');
});

function go(to: string) {
  navOpen.value = false;
  navigate(to);
}

const userOptions = computed(() => [
  { content: auth.user?.email ?? '', value: 'settings', divider: true },
  { content: t('nav.orgs'), value: 'orgs' },
  { content: t('nav.settings'), value: 'settings' },
  {
    content: `${t('settings.languageLabel')} · ${currentLocaleLabel.value}`,
    value: 'locale',
    divider: true,
  },
  { content: t('nav.logout'), value: 'logout' },
]);

function onUserMenu(value: string) {
  if (value === 'orgs') navigate('/orgs');
  if (value === 'settings') navigate('/settings');
  if (value === 'locale') cycleLocale();
  if (value === 'logout') handleLogout();
}

// Org switcher list: root orgs first, then their sub-orgs indented below each parent
const orgOptions = computed(() => {
  const roots = orgStore.orgs.filter((o) => o.depth === 0);
  const result: { label: string; value: string; depth: number }[] = [];
  for (const root of roots) {
    result.push({ label: root.name, value: root.id, depth: 0 });
    const subs = orgStore.orgs.filter((o) => o.parent_org_id === root.id);
    for (const sub of subs) {
      result.push({ label: sub.name, value: sub.id, depth: 1 });
    }
  }
  return result;
});

// ── Lifecycle ────────────────────────────────────────────────────────────────

const workspaceLoaded = ref(false);

async function loadWorkspace() {
  await orgStore.fetchOrgs();
  if (orgStore.currentOrg) {
    await projectStore.fetchProjects(orgStore.currentOrg.id);
    persistentNotifStore.startPolling(orgStore.currentOrg.id);
  }
  workspaceLoaded.value = true;
  await serverStore.fetchServers();
}

onMounted(async () => {
  document.addEventListener('click', onDocumentClick, true);
  document.addEventListener('input', onDocumentInput, true);
  try {
    await loadWorkspace();
    if (pageLost.value) startPage();
  } catch (error) {
    // Shown in place of the page.
    if (!(error instanceof UnreachableError)) throw error;
  }
});

onUnmounted(() => {
  persistentNotifStore.stopPolling();
  document.removeEventListener('click', onDocumentClick, true);
  document.removeEventListener('input', onDocumentInput, true);
});

// ── Losing the server ────────────────────────────────────────────────────────
// A page that never got its data would look empty, as if the data were gone, so it
// makes way for the message. A page that has data, or that somebody typed in,
// stays as it is with the message above it.

// Getting here may already have failed.
const pageLost = ref(connection.unreachable);
const retrying = ref(false);
let typed = false;
let loadsBefore = connection.loads;

function onDocumentInput() {
  typed = true;
}

function startPage() {
  pageLost.value = false;
  typed = false;
  loadsBefore = connection.loads;
}

function keepsPage() {
  if (!workspaceLoaded.value) return false;
  const editing =
    String(route.name).startsWith('editor') &&
    projectStore.openTabs.length > 0 &&
    projectStore.currentProject?.id === currentProjectId.value;
  return editing || typed || connection.loads > loadsBefore;
}

watch(() => route.path, startPage);
watch(
  () => connection.failedLoads,
  () => {
    if (!keepsPage()) pageLost.value = true;
  },
  { flush: 'sync' }
);

const hasUnsavedEdits = computed(() => projectStore.openTabs.some((tab) => tab.dirty));

async function retry() {
  retrying.value = true;
  try {
    if (!(await ping())) return;
    if (!auth.user) await auth.fetchMe();
    await enterWorkspace(route.params);
    await loadWorkspace();
    if (projectStore.rulesetsError) await projectStore.fetchRulesets();
    if (!connection.unreachable) startPage();
  } catch (error: any) {
    if (!(error instanceof UnreachableError)) MessagePlugin.error(error.message);
  } finally {
    retrying.value = false;
  }
}

watch(currentOrgId, async (id) => {
  if (id) {
    await serverStore.fetchServers();
    persistentNotifStore.stopPolling();
    persistentNotifStore.startPolling(id);
  }
});

// ── Helpers ──────────────────────────────────────────────────────────────────

function navigate(to: string, query?: Record<string, string>) {
  router.push(query ? { path: to, query } : to);
}

async function onOrgChange(value: string) {
  await orgStore.selectOrg(value);
  await projectStore.fetchProjects(value);
  orgSwitcherOpen.value = false;
  navigate(`/orgs/${value}/projects`);
}

function cycleLocale() {
  const locales = LOCALE_OPTIONS.map((option) => option.value);
  const index = locales.indexOf(currentLocale.value);
  setLocale(locales[(index + 1) % locales.length]);
}

// The palette listens to both keys; this is the one people expect on their system.
const SEARCH_SHORTCUT = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘ K' : 'Ctrl K';

function triggerGlobalCommandPalette() {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
}

function handleLogout() {
  auth.logout();
  router.push('/login');
}

async function handleCreateOrg() {
  if (!newOrgName.value.trim()) {
    MessagePlugin.warning(t('org.nameRequired'));
    return;
  }
  creatingOrg.value = true;
  try {
    const org = await orgStore.createOrg(newOrgName.value.trim(), newOrgDesc.value || undefined);
    newOrgName.value = '';
    newOrgDesc.value = '';
    showCreateOrg.value = false;
    orgSwitcherOpen.value = false;
    await projectStore.fetchProjects(org.id);
    MessagePlugin.success(t('org.createSuccess'));
    navigate(`/orgs/${org.id}/projects`);
  } catch (error: any) {
    MessagePlugin.error(error.message);
  } finally {
    creatingOrg.value = false;
  }
}
</script>

<template>
  <div class="app-shell">
    <section class="main-shell">
      <header class="topbar">
        <button
          class="topbar__brand"
          :aria-label="t('nav.dashboard')"
          @click="navigate('/dashboard')"
        >
          <img :src="platformLogo" alt="" />
          <strong>Ordo</strong>
        </button>
        <button
          class="topbar__menu"
          :aria-expanded="navOpen"
          :aria-label="t('workbench.menu')"
          @click="navOpen = !navOpen"
        >
          <t-icon :name="navOpen ? 'close' : 'view-list'" size="16px" />
          <span>{{ activeNavLabel }}</span>
        </button>
        <nav class="topbar__nav" :class="{ 'is-open': navOpen }" :aria-label="t('workbench.menu')">
          <template v-for="item in navItems" :key="item.value">
            <button
              v-if="!item.children"
              class="nav-item"
              :class="{ 'is-active': item.active }"
              :aria-current="item.active ? 'page' : undefined"
              @click="go(item.to!)"
            >
              <t-icon class="nav-item__icon" :name="NAV_ICONS[item.value]" size="14px" />
              {{ item.label }}
            </button>
            <t-dropdown
              v-else
              trigger="click"
              :options="
                item.children.map((c) => ({ content: c.label, value: c.to, active: c.active }))
              "
              @click="(o: any) => go(o.value)"
            >
              <button class="nav-item" :class="{ 'is-active': item.active }">
                <t-icon class="nav-item__icon" :name="NAV_ICONS[item.value]" size="14px" />
                {{ item.children.find((c) => c.active)?.label ?? item.label }}
                <t-icon name="chevron-down" size="12px" />
              </button>
            </t-dropdown>
          </template>
        </nav>

        <div class="topbar__actions">
          <!-- Search -->
          <button class="command-trigger" @click="triggerGlobalCommandPalette">
            <t-icon name="search" />
            <span>{{ t('workbench.search') }}</span>
            <kbd>{{ SEARCH_SHORTCUT }}</kbd>
          </button>

          <!-- Org switcher -->
          <div
            v-if="workspaceLoaded || orgStore.currentOrg"
            ref="orgSwitcherRef"
            class="topbar-pill-wrap topbar__org"
          >
            <button
              class="topbar-pill topbar-pill--org"
              :class="{ 'is-open': orgSwitcherOpen }"
              @click="orgSwitcherOpen = !orgSwitcherOpen"
            >
              <t-icon name="institution" size="13px" />
              <span class="topbar-pill__text">{{
                orgStore.currentOrg?.name ?? t('shell.noOrg')
              }}</span>
              <t-icon
                name="chevron-down"
                size="12px"
                class="topbar-pill__arrow"
                :class="{ 'is-flipped': orgSwitcherOpen }"
              />
            </button>

            <div v-show="orgSwitcherOpen" class="topbar-dropdown topbar-dropdown--orgs">
              <div class="topbar-dropdown__header">{{ t('shell.currentOrg') }}</div>
              <button
                v-for="org in orgOptions"
                :key="org.value"
                class="topbar-dropdown__item"
                :class="{ 'is-active': org.value === currentOrgId, 'is-suborg': org.depth > 0 }"
                @click="onOrgChange(org.value)"
              >
                <span
                  v-if="org.depth > 0"
                  class="suborg-indent-connector"
                  aria-hidden="true"
                ></span>
                <t-icon :name="org.depth > 0 ? 'root-list' : 'institution'" size="13px" />
                <span>{{ org.label }}</span>
                <t-icon
                  v-if="org.value === currentOrgId"
                  name="check"
                  size="13px"
                  class="topbar-dropdown__check"
                />
              </button>
              <div class="topbar-dropdown__footer">
                <button class="topbar-dropdown__action" @click="showCreateOrg = true">
                  <t-icon name="add" size="13px" />
                  <span>{{ t('org.new') }}</span>
                </button>
              </div>
            </div>
          </div>

          <!-- ── Project switcher ── -->
          <div
            v-if="currentOrgId && projectStore.projects.length > 0"
            ref="projectPickerRef"
            class="topbar-pill-wrap"
          >
            <button
              class="topbar-pill"
              :class="{ 'is-open': projectPickerOpen }"
              @click="projectPickerOpen = !projectPickerOpen"
            >
              <t-icon name="layers" size="13px" />
              <span class="topbar-pill__text">{{
                currentProject?.name ?? t('shell.noProject')
              }}</span>
              <t-icon
                name="chevron-down"
                size="12px"
                class="topbar-pill__arrow"
                :class="{ 'is-flipped': projectPickerOpen }"
              />
            </button>

            <div v-show="projectPickerOpen" class="topbar-dropdown topbar-dropdown--wide">
              <div class="topbar-dropdown__header">{{ t('shell.switchProject') }}</div>
              <button
                v-for="proj in projectOptions"
                :key="proj.id"
                class="topbar-dropdown__item"
                :class="{ 'is-active': proj.active }"
                @click="switchProject(proj.id)"
              >
                <t-icon name="layers" size="13px" />
                <span>{{ proj.name }}</span>
                <t-icon
                  v-if="proj.active"
                  name="check"
                  size="13px"
                  class="topbar-dropdown__check"
                />
              </button>
            </div>
          </div>

          <!-- ── Server health indicator ── -->
          <div v-if="currentProject" ref="healthRef" class="topbar-pill-wrap topbar__engine">
            <button
              class="topbar-pill"
              :class="{ 'is-open': healthOpen }"
              @click="healthOpen = !healthOpen"
            >
              <span class="health-dot" :class="`health-dot--${boundServerStatus}`" />
              <span class="topbar-pill__text">
                {{ boundServer?.name ?? t('shell.defaultEngine') }}
              </span>
            </button>

            <div v-show="healthOpen" class="topbar-dropdown topbar-dropdown--health">
              <div class="topbar-dropdown__header">{{ t('shell.engineStatus') }}</div>
              <template v-if="boundServer">
                <div class="health-row">
                  <span>{{ t('shell.healthStatus') }}</span>
                  <t-tag :theme="statusTheme(boundServer.status)" variant="light" size="small">
                    {{ boundServer.status }}
                  </t-tag>
                </div>
                <div class="health-row">
                  <span>{{ t('shell.healthVersion') }}</span>
                  <strong>{{ boundServer.version || '-' }}</strong>
                </div>
                <div class="health-row">
                  <span>URL</span>
                  <span class="health-url">{{ boundServer.url }}</span>
                </div>
                <div class="health-row">
                  <span>{{ t('shell.healthLastSeen') }}</span>
                  <strong>{{
                    boundServer.last_seen
                      ? new Date(boundServer.last_seen).toLocaleString()
                      : t('shell.never')
                  }}</strong>
                </div>
                <button
                  class="health-detail-link"
                  @click="
                    healthOpen = false;
                    navigate(`/orgs/${currentOrgId}/servers`);
                  "
                >
                  {{ t('shell.openRegistry') }} →
                </button>
              </template>
              <div v-else class="health-default-msg">{{ t('shell.defaultEngineHint') }}</div>
            </div>
          </div>

          <!-- ── Notification bell ── -->
          <div ref="notifRef" class="topbar-pill-wrap">
            <button
              class="topbar-pill topbar-pill--icon"
              :class="{
                'is-open': notifOpen,
                'has-unread': bellUnread > 0,
              }"
              @click="toggleNotif()"
            >
              <t-icon name="notification" size="16px" />
              <span v-if="bellUnread > 0" class="notif-badge">
                {{ bellUnread > 99 ? '99+' : bellUnread }}
              </span>
            </button>

            <div v-show="notifOpen" class="topbar-dropdown topbar-dropdown--notif">
              <div class="topbar-dropdown__header">
                <span>{{ t('shell.notifications') }}</span>
                <button
                  v-if="bellUnread > 0"
                  class="notif-mark-read"
                  @click="handleBellMarkAllRead()"
                >
                  {{ t('shell.markAllRead') }}
                </button>
              </div>

              <div v-if="bellItems.length === 0" class="notif-empty">
                <t-icon name="notification" size="24px" style="opacity: 0.25" />
                <span>{{ t('shell.noNotifications') }}</span>
              </div>

              <div v-else class="notif-list">
                <div
                  v-for="n in bellItems"
                  :key="n.id"
                  class="notif-item"
                  :class="{ 'notif-item--unread': !n.read, 'notif-item--clickable': !!n.onClick }"
                  @click="n.onClick?.()"
                >
                  <span class="notif-icon" :class="`notif-icon--${n.iconType}`">
                    <t-icon :name="n.icon" size="14px" />
                  </span>
                  <div class="notif-content">
                    <div class="notif-title">{{ n.title }}</div>
                    <div v-if="n.message" class="notif-message">{{ n.message }}</div>
                    <div class="notif-time">{{ formatNotifTime(n.time) }}</div>
                  </div>
                </div>
              </div>

              <div v-if="currentOrgId" class="topbar-dropdown__footer">
                <button
                  class="topbar-dropdown__action"
                  @click="
                    notifOpen = false;
                    navigate(`/orgs/${currentOrgId}/notifications`);
                  "
                >
                  <t-icon name="inbox" size="13px" />
                  <span>{{ t('notifications.viewInbox') }}</span>
                </button>
              </div>
            </div>
          </div>
          <t-dropdown
            trigger="click"
            placement="bottom-right"
            :max-column-width="280"
            :options="userOptions"
            @click="(o: any) => onUserMenu(o.value)"
          >
            <button class="avatar" :aria-label="t('nav.userMenu')">
              {{ auth.user?.display_name?.[0]?.toUpperCase() ?? '?' }}
            </button>
          </t-dropdown>
        </div>
      </header>

      <div v-if="connection.unreachable && !pageLost" class="connection-bar" role="alert">
        <t-icon name="error-circle" size="14px" />
        <strong>{{ t('connection.unreachable') }}</strong>
        <span v-if="hasUnsavedEdits">{{ t('connection.editsKept') }}</span>
        <button :disabled="retrying" @click="retry">{{ t('connection.retry') }}</button>
      </div>

      <main class="app-content">
        <ConnectionLost v-if="pageLost" :retrying="retrying" @retry="retry" />
        <RouterView v-else v-slot="{ Component }">
          <Transition name="page-fade" mode="out-in">
            <component :is="Component" :key="viewKey" />
          </Transition>
        </RouterView>
      </main>
    </section>
  </div>

  <t-dialog
    v-model:visible="showCreateOrg"
    :header="t('org.createDialog')"
    :confirm-btn="{ content: t('common.create'), loading: creatingOrg }"
    width="460px"
    @confirm="handleCreateOrg"
    @close="showCreateOrg = false"
  >
    <t-form label-align="top">
      <t-form-item :label="t('org.nameLabel')" required>
        <t-input
          v-model="newOrgName"
          :placeholder="t('org.namePlaceholder')"
          autofocus
          @keyup.enter="handleCreateOrg"
        />
      </t-form-item>
      <t-form-item :label="t('org.descLabel')">
        <t-input v-model="newOrgDesc" :placeholder="t('org.descPlaceholder')" />
      </t-form-item>
    </t-form>
  </t-dialog>
</template>

<style scoped>
.app-shell {
  height: 100vh;
  height: 100dvh;
  background: var(--ordo-bg-app);
  color: var(--ordo-text-primary);
  overflow: hidden;
}

.main-shell {
  height: 100%;
  min-width: 0;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

/* ── Top bar: the only navigation row ───────────────────────────────────────── */

.topbar {
  position: relative;
  z-index: 999;
  flex-shrink: 0;
  height: 44px;
  padding: 0 12px;
  border-bottom: 1px solid var(--ordo-topbar-border);
  background: var(--ordo-bg-topbar);
  display: flex;
  align-items: center;
  gap: 8px;
}

.topbar button {
  font-family: inherit;
}

.topbar__brand {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px 0 4px;
  border: 0;
  background: none;
  color: var(--ordo-text-primary);
  cursor: pointer;
}

.topbar__brand img {
  width: 26px;
  height: 26px;
  object-fit: contain;
}

.topbar__brand strong {
  font-size: 17px;
  letter-spacing: -0.01em;
}

.topbar__nav {
  display: flex;
  align-self: stretch;
  gap: 2px;
}

.nav-item {
  height: 100%;
  padding: 0 10px;
  border: 0;
  border-bottom: 2px solid transparent;
  background: none;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 13px;
  font-weight: 500;
  color: var(--ordo-text-secondary);
  white-space: nowrap;
  cursor: pointer;
}

.nav-item__icon {
  margin-right: 2px;
  color: var(--ordo-text-tertiary);
}

.nav-item:hover {
  color: var(--ordo-text-primary);
  background: var(--ordo-hover-bg);
}

.nav-item.is-active {
  color: var(--ordo-accent);
  border-bottom-color: var(--ordo-accent);
}

.nav-item.is-active .nav-item__icon {
  color: inherit;
}

.topbar button:focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.topbar__menu {
  display: none;
}

.topbar__actions {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.command-trigger {
  height: 32px;
  padding: 0 8px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  display: flex;
  align-items: center;
  gap: 6px;
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-secondary);
  font-size: 13px;
  white-space: nowrap;
  cursor: pointer;
}

.command-trigger:hover {
  border-color: var(--ordo-accent);
}

.command-trigger kbd {
  font: inherit;
  font-size: 11px;
  color: var(--ordo-text-tertiary);
}

.avatar {
  width: 30px;
  height: 30px;
  flex-shrink: 0;
  border: 0;
  border-radius: 50%;
  background: var(--ordo-bg-avatar);
  color: var(--ordo-text-primary);
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
}

/* ── Pill buttons + dropdowns ───────────────────────────────────────────────── */

.topbar-pill-wrap {
  position: relative;
  flex-shrink: 0;
}

.topbar-pill {
  height: 32px;
  padding: 0 8px;
  border: 1px solid transparent;
  border-radius: var(--ordo-radius-md);
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 500;
  color: var(--ordo-text-primary);
  background: none;
  cursor: pointer;
  transition:
    border-color 0.12s,
    background 0.12s,
    color 0.12s;
  white-space: nowrap;
}

.topbar-pill:hover {
  border-color: var(--ordo-border-color);
  color: var(--ordo-text-primary);
}

.topbar-pill.is-open {
  border-color: var(--ordo-border-color);
  background: var(--ordo-bg-panel);
}

.topbar-pill--icon {
  padding: 0 8px;
  position: relative;
}

.topbar-pill__text {
  max-width: 120px;
  overflow: hidden;
  text-overflow: ellipsis;
}

.topbar-pill__arrow {
  margin-left: auto;
  color: var(--ordo-text-tertiary);
  transition: transform 0.15s;
}

.topbar-pill__arrow.is-flipped {
  transform: rotate(180deg);
}

/* Shared dropdown panel */
.topbar-dropdown {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  z-index: 900;
  min-width: 220px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-panel);
  box-shadow: var(--ordo-shadow-md);
  overflow: hidden;
}

.topbar-dropdown--wide {
  min-width: 240px;
}

.topbar-dropdown--orgs {
  min-width: 250px;
}

.topbar-dropdown--health {
  min-width: 260px;
}

.topbar-dropdown--notif {
  min-width: 320px;
  max-width: 360px;
}

.topbar-dropdown__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 14px 8px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--ordo-text-tertiary);
  border-bottom: 1px solid var(--ordo-border-light);
}

.topbar-dropdown__item {
  width: 100%;
  padding: 9px 14px;
  border: none;
  background: transparent;
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  color: var(--ordo-text-primary);
  cursor: pointer;
  transition: background 0.1s;
  text-align: left;
}

.topbar-dropdown__item:hover {
  background: var(--ordo-bg-item-hover);
  color: var(--ordo-text-primary);
}

.topbar-dropdown__item.is-active {
  color: var(--ordo-text-primary);
  font-weight: 600;
}

.topbar-dropdown__check {
  margin-left: auto;
  color: var(--ordo-accent);
}

/* Sub-org items: indented with a connector line */
.topbar-dropdown__item.is-suborg {
  padding-left: 10px;
  background: var(--ordo-bg-app);
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.topbar-dropdown__item.is-suborg:hover {
  background: var(--ordo-bg-item-hover);
  color: var(--ordo-text-primary);
}

.topbar-dropdown__item.is-suborg.is-active {
  color: var(--ordo-text-primary);
}

.suborg-indent-connector {
  display: inline-block;
  width: 12px;
  height: 14px;
  flex-shrink: 0;
  border-left: 1.5px solid var(--ordo-border-color);
  border-bottom: 1.5px solid var(--ordo-border-color);
  border-bottom-left-radius: 3px;
  margin-right: -2px;
  margin-bottom: -2px;
  align-self: flex-end;
}

.topbar-dropdown__footer {
  padding: 8px;
  border-top: 1px solid var(--ordo-border-light);
}

.topbar-dropdown__action {
  width: 100%;
  min-height: 34px;
  padding: 0 10px;
  border: 1px dashed var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-app);
  display: flex;
  align-items: center;
  gap: 8px;
  color: var(--ordo-text-primary);
  cursor: pointer;
  transition:
    background 0.1s,
    border-color 0.1s;
}

.topbar-dropdown__action:hover {
  background: var(--ordo-bg-item-hover);
  border-color: var(--ordo-border-color);
}

/* ── Health dropdown ─────────────────────────────────────────────────────────── */

.health-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  flex-shrink: 0;
}

.health-dot--online {
  background: #34c759;
  box-shadow: 0 0 0 2px rgba(52, 199, 89, 0.2);
}
.health-dot--degraded {
  background: #ff9500;
  box-shadow: 0 0 0 2px rgba(255, 149, 0, 0.2);
}
.health-dot--offline {
  background: #ff3b30;
  box-shadow: 0 0 0 2px rgba(255, 59, 48, 0.2);
}
.health-dot--default {
  background: #aeaaa2;
}

.health-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 14px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
  border-bottom: 1px solid var(--ordo-border-light);
}

.health-row strong {
  color: var(--ordo-text-primary);
}

.health-url {
  font-family: var(--ordo-font-mono);
  font-size: 11px;
  color: var(--ordo-text-secondary);
  word-break: break-all;
  text-align: right;
  max-width: 160px;
}

.health-default-msg {
  padding: 16px 14px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
  text-align: center;
}

.health-detail-link {
  display: block;
  width: 100%;
  padding: 8px 14px;
  border: none;
  background: transparent;
  font-size: 12px;
  color: var(--ordo-accent);
  cursor: pointer;
  text-align: left;
  transition: background 0.1s;
}

.health-detail-link:hover {
  background: var(--ordo-accent-bg);
}

/* ── Notification dropdown ───────────────────────────────────────────────────── */

.notif-badge {
  position: absolute;
  top: 0;
  right: -2px;
  min-width: 16px;
  height: 16px;
  padding: 0 4px;
  border-radius: 999px;
  background: var(--ordo-error);
  color: var(--ordo-text-inverse);
  font-size: 10px;
  font-weight: 700;
  display: flex;
  align-items: center;
  justify-content: center;
  line-height: 1;
  pointer-events: none;
}

.notif-mark-read {
  border: none;
  background: transparent;
  font-size: 11px;
  color: var(--ordo-accent);
  cursor: pointer;
  padding: 0;
  font-weight: 500;
}

.notif-mark-read:hover {
  text-decoration: underline;
}

.notif-empty {
  padding: 28px 16px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  color: var(--ordo-text-tertiary);
}

.notif-list {
  max-height: 360px;
  overflow-y: auto;
}

.notif-item {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--ordo-border-light);
  transition: background 0.1s;
}

.notif-item:last-child {
  border-bottom: none;
}

.notif-item:hover {
  background: var(--ordo-bg-item-hover);
}

.notif-item--unread {
  background: var(--ordo-bg-selected);
}

.notif-item--clickable {
  cursor: pointer;
}

.notif-icon {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
}

.notif-icon--success {
  background: var(--ordo-success-bg);
  color: var(--ordo-success);
}
.notif-icon--error {
  background: var(--ordo-error-bg);
  color: var(--ordo-error);
}
.notif-icon--warning {
  background: var(--ordo-warning-bg);
  color: var(--ordo-warning);
}
.notif-icon--info {
  background: var(--ordo-accent-bg);
  color: var(--ordo-accent);
}

.notif-content {
  min-width: 0;
  flex: 1;
}

.notif-title {
  font-size: 13px;
  font-weight: 500;
  color: var(--ordo-text-primary);
  line-height: 1.4;
}

.notif-message {
  margin-top: 2px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
  line-height: 1.4;
  word-break: break-word;
}

.notif-time {
  margin-top: 4px;
  font-size: 11px;
  color: var(--ordo-text-tertiary);
}

/* ── Connection message above a page that keeps its content ─────────────────── */

.connection-bar {
  flex-shrink: 0;
  min-height: 34px;
  padding: 4px 12px;
  display: flex;
  align-items: center;
  gap: 8px;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-warning-bg);
  color: var(--ordo-warning);
  font-size: 13px;
}

.connection-bar button {
  height: 24px;
  padding: 0 10px;
  border: 1px solid var(--ordo-control-border);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
  font: inherit;
  cursor: pointer;
}

.connection-bar button:disabled {
  opacity: 0.5;
  cursor: default;
}

/* ── App content ─────────────────────────────────────────────────────────────── */

.app-content {
  min-height: 0;
  flex: 1;
  overflow: hidden;
}

.page-fade-enter-active,
.page-fade-leave-active {
  transition: opacity 0.14s ease;
}

.page-fade-enter-from,
.page-fade-leave-to {
  opacity: 0;
}

@media (max-width: 1320px) {
  .command-trigger span,
  .command-trigger kbd {
    display: none;
  }
}

@media (min-width: 1081px) and (max-width: 1320px) {
  .nav-item__icon {
    display: none;
  }
}

/* Below this width the bar keeps identity, search and alerts; pages move into one menu. */
@media (max-width: 1080px) {
  .topbar__brand strong {
    display: none;
  }

  .topbar__menu {
    height: 34px;
    padding: 0 10px;
    border: 1px solid var(--ordo-border-color);
    border-radius: var(--ordo-radius-md);
    background: none;
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 14px;
    font-weight: 600;
    color: var(--ordo-text-primary);
    white-space: nowrap;
    min-width: 0;
  }

  .topbar__menu span {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .topbar__actions {
    flex-shrink: 0;
  }

  .topbar__brand {
    flex-shrink: 0;
  }

  .topbar__nav {
    display: none;
  }

  .topbar__nav.is-open {
    position: absolute;
    top: 44px;
    left: 0;
    right: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    padding: 8px;
    border-bottom: 1px solid var(--ordo-border-color);
    background: var(--ordo-bg-topbar);
    box-shadow: var(--ordo-shadow-md);
  }

  .topbar__nav.is-open .nav-item {
    width: 100%;
    height: 44px;
    border: 0;
    border-radius: var(--ordo-radius-md);
    font-size: 14px;
  }

  .topbar__nav.is-open .nav-item.is-active {
    background: var(--ordo-accent-bg);
  }
}

@media (max-width: 720px) {
  .topbar {
    padding: 0 8px;
    gap: 4px;
  }

  .topbar__actions {
    gap: 0;
  }

  .topbar__org,
  .topbar__engine {
    display: none;
  }

  .topbar-pill__text {
    max-width: 84px;
  }

  .topbar-dropdown {
    position: fixed;
    top: 48px;
    left: 8px;
    right: 8px;
    width: auto;
  }
}
</style>
