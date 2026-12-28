<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { useRoute, useRouter } from 'vue-router';
import { DialogPlugin, MessagePlugin } from 'tdesign-vue-next';
import { serverApi, connectTokenApi } from '@/api/platform-client';
import type { ServerInfo, ConnectTokenInfo } from '@/api/types';
import { useAuthStore } from '@/stores/auth';
import { readReturnTo } from '@/utils/return-to';

interface HealthPayload {
  online: boolean;
  response?: string;
  error?: string;
  url: string;
}

interface MetricSample {
  name: string;
  value: string;
  labels: string[];
}

type ServerFilter = 'active' | 'offline' | 'all';

const { t } = useI18n();
const router = useRouter();
const route = useRoute();
const auth = useAuthStore();

// Connect tokens are org-scoped — only shown on the /orgs/:orgId/servers route.
const orgId = computed(() => (route.params.orgId as string) || '');

const tokens = ref<ConnectTokenInfo[]>([]);
const loadingTokens = ref(false);
const creatingToken = ref(false);
const revokingTokenId = ref<string | null>(null);

const createDialogVisible = ref(false);
const newLabel = ref('');

const createdDialogVisible = ref(false);
const createdToken = ref('');
const createdLabel = ref<string | null>(null);
// Each engine needs its own server token; generate one so the command runs as is.
const createdServerToken = ref('');
// Everything an engine needs to register and receive releases. Only ENGINE_HOST
// and NATS_HOST depend on the machine and can't be known here.
const createdUsage = computed(() =>
  [
    'docker run -d --name ordo-engine -p 8080:8080 \\',
    `  -e ORDO_PLATFORM_URL=${window.location.origin} \\`,
    `  -e ORDO_CONNECT_TOKEN=${createdToken.value} \\`,
    `  -e ORDO_SERVER_TOKEN=${createdServerToken.value} \\`,
    `  -e ORDO_SERVER_NAME=${serverNameFromLabel(createdLabel.value)} \\`,
    '  -e ORDO_SERVER_URL=http://ENGINE_HOST:8080 \\',
    '  -e ORDO_NATS_URL=nats://NATS_HOST:4222 \\',
    '  ghcr.io/ordo-engine/ordo:latest',
  ].join('\n')
);

function serverNameFromLabel(label: string | null) {
  const slug = (label ?? '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return slug || 'ordo-engine';
}

function randomServerToken() {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return 'srvtok_' + Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

// Set when another page (e.g. an environment form) sent the user here to connect a server.
const returnTo = readReturnTo(route.query);

// While the "token created" dialog is open, watch for the new engine to register.
const knownServerIds = ref<Set<string>>(new Set());
const connectedServer = ref<ServerInfo | null>(null);
let connectPoll: ReturnType<typeof setInterval> | null = null;

function startConnectPoll() {
  stopConnectPoll();
  knownServerIds.value = new Set(servers.value.map((s) => s.id));
  connectedServer.value = null;
  connectPoll = setInterval(async () => {
    if (!auth.token) return;
    try {
      const list = await serverApi.list(auth.token);
      servers.value = list;
      const fresh = list.find((s) => !knownServerIds.value.has(s.id));
      if (fresh) {
        connectedServer.value = fresh;
        stopConnectPoll();
      }
    } catch {
      // Keep waiting; a transient error shouldn't close the flow.
    }
  }, 3000);
}

function stopConnectPoll() {
  if (connectPoll) clearInterval(connectPoll);
  connectPoll = null;
}

function finishConnect() {
  createdDialogVisible.value = false;
  stopConnectPoll();
  if (!returnTo) return;
  const target = router.resolve(returnTo);
  router.push({
    path: target.path,
    query: connectedServer.value
      ? { ...target.query, connectedServer: connectedServer.value.id }
      : target.query,
  });
}

const loadingServers = ref(false);
const removingServerId = ref<string | null>(null);
const servers = ref<ServerInfo[]>([]);
const serverFilter = ref<ServerFilter>('active');
const keyword = ref('');

const healthDialogVisible = ref(false);
const healthDialogServer = ref<ServerInfo | null>(null);
const healthLoading = ref(false);
const healthRawOpen = ref(false);
const healthContent = ref<HealthPayload | null>(null);

const metricsDialogVisible = ref(false);
const metricsDialogServer = ref<ServerInfo | null>(null);
const metricsLoading = ref(false);
const metricsRawOpen = ref(false);
const metricsRaw = ref('');
const metricsParsed = ref<MetricSample[]>([]);

const filterOptions = computed(() => [
  { label: t('settings.serverRegistry.filterActive'), value: 'active' },
  { label: t('settings.serverRegistry.filterOffline'), value: 'offline' },
  { label: t('settings.serverRegistry.filterAll'), value: 'all' },
]);

const columns = computed(() => [
  { colKey: 'name', title: t('settings.serverRegistry.serverName'), width: 240 },
  { colKey: 'url', title: t('settings.serverRegistry.endpoint'), width: 200 },
  {
    colKey: 'status',
    title: t('settings.serverRegistry.status'),
    width: 92,
    align: 'center' as const,
  },
  { colKey: 'version', title: t('settings.serverRegistry.version'), width: 96 },
  { colKey: 'last_seen', title: t('settings.serverRegistry.lastSeen'), width: 144 },
  { colKey: 'registered_at', title: t('settings.serverRegistry.registeredAt'), width: 144 },
  { colKey: 'labels', title: t('settings.serverRegistry.labels'), width: 160 },
  {
    colKey: 'actions',
    title: t('settings.serverRegistry.actions'),
    width: 148,
    align: 'right' as const,
    fixed: 'right' as const,
  },
]);

const filteredServers = computed(() => {
  const query = keyword.value.trim().toLowerCase();
  const statusWeight: Record<ServerInfo['status'], number> = {
    online: 0,
    degraded: 1,
    offline: 2,
  };

  return servers.value
    .filter((server) => {
      if (serverFilter.value === 'active' && server.status === 'offline') return false;
      if (serverFilter.value === 'offline' && server.status !== 'offline') return false;
      if (!query) return true;
      return [
        server.name,
        server.url,
        server.version ?? '',
        ...Object.entries(server.labels).map(([key, value]) => `${key}=${value}`),
      ]
        .join(' ')
        .toLowerCase()
        .includes(query);
    })
    .slice()
    .sort((left, right) => {
      const statusDelta = statusWeight[left.status] - statusWeight[right.status];
      if (statusDelta !== 0) return statusDelta;
      const leftSeen = left.last_seen ? new Date(left.last_seen).getTime() : 0;
      const rightSeen = right.last_seen ? new Date(right.last_seen).getTime() : 0;
      if (leftSeen !== rightSeen) return rightSeen - leftSeen;
      return new Date(right.registered_at).getTime() - new Date(left.registered_at).getTime();
    });
});

function formatTimestamp(value: string | null | undefined) {
  if (!value) return t('settings.serverRegistry.neverSeen');
  return new Date(value).toLocaleString();
}

function formatTimestampParts(value: string | null | undefined) {
  if (!value) {
    return {
      primary: t('settings.serverRegistry.neverSeen'),
      secondary: '',
    };
  }

  const date = new Date(value);
  return {
    primary: date.toLocaleDateString(),
    secondary: date.toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    }),
  };
}

function statusLabel(status: ServerInfo['status']) {
  return t(`settings.serverRegistry.statusMap.${status}`);
}

function serverTheme(status: ServerInfo['status']) {
  switch (status) {
    case 'online':
      return 'success';
    case 'degraded':
      return 'warning';
    default:
      return 'danger';
  }
}

function parseMetrics(raw: string): MetricSample[] {
  return raw
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('#'))
    .map((line) => {
      const match = line.match(/^([^\s{]+)(?:\{([^}]*)\})?\s+(.+)$/);
      if (!match) return { name: line, value: '', labels: [] };
      const [, name, labelsPart, value] = match;
      const labels = labelsPart
        ? labelsPart
            .split(/,(?=[a-zA-Z_][a-zA-Z0-9_]*=)/)
            .map((label) => label.trim())
            .filter(Boolean)
        : [];
      return { name, value: value.trim(), labels };
    });
}

async function loadServers() {
  if (!auth.token) return;
  loadingServers.value = true;
  try {
    servers.value = await serverApi.list(auth.token);
  } catch {
    MessagePlugin.error(t('settings.serverRegistry.loadFailed'));
  } finally {
    loadingServers.value = false;
  }
}

async function openHealth(server: ServerInfo) {
  if (!auth.token) return;
  healthDialogServer.value = server;
  healthDialogVisible.value = true;
  healthRawOpen.value = false;
  healthLoading.value = true;
  try {
    healthContent.value = await serverApi.getHealth(auth.token, server.id);
  } catch (error: any) {
    healthContent.value = {
      online: false,
      error: error.message || t('settings.serverRegistry.healthFailed'),
      url: server.url,
    };
  } finally {
    healthLoading.value = false;
  }
}

async function openMetrics(server: ServerInfo) {
  if (!auth.token) return;
  metricsDialogServer.value = server;
  metricsDialogVisible.value = true;
  metricsRawOpen.value = false;
  metricsLoading.value = true;
  try {
    const raw = await serverApi.getMetrics(auth.token, server.id);
    metricsRaw.value = raw;
    metricsParsed.value = parseMetrics(raw);
  } catch (error: any) {
    metricsRaw.value = error.message || t('settings.serverRegistry.metricsFailed');
    metricsParsed.value = [];
  } finally {
    metricsLoading.value = false;
  }
}

async function removeServer(server: ServerInfo) {
  if (!auth.token) return;

  const dialog = DialogPlugin.confirm({
    header: t('settings.serverRegistry.removeDialog'),
    body: t('settings.serverRegistry.removeConfirm', { name: server.name }),
    confirmBtn: { content: t('common.confirm'), theme: 'danger' },
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      removingServerId.value = server.id;
      try {
        await serverApi.delete(auth.token!, server.id);
        servers.value = servers.value.filter((item) => item.id !== server.id);
        dialog.hide();
        MessagePlugin.success(t('settings.serverRegistry.removeSuccess'));
      } catch {
        MessagePlugin.error(t('settings.serverRegistry.removeFailed'));
      } finally {
        removingServerId.value = null;
      }
    },
  });
}

async function loadTokens() {
  if (!auth.token || !orgId.value) return;
  loadingTokens.value = true;
  try {
    tokens.value = await connectTokenApi.list(auth.token, orgId.value);
  } catch {
    // Caller may lack view permission — keep the section quiet rather than error.
    tokens.value = [];
  } finally {
    loadingTokens.value = false;
  }
}

function openCreate() {
  newLabel.value = '';
  createDialogVisible.value = true;
}

async function confirmCreate() {
  if (!auth.token || !orgId.value) return;
  creatingToken.value = true;
  try {
    const res = await connectTokenApi.create(
      auth.token,
      orgId.value,
      newLabel.value.trim() || undefined
    );
    createDialogVisible.value = false;
    createdToken.value = res.token;
    createdLabel.value = res.label;
    createdServerToken.value = randomServerToken();
    createdDialogVisible.value = true;
    startConnectPoll();
    await loadTokens();
  } catch {
    MessagePlugin.error(t('settings.connectTokens.createFailed'));
  } finally {
    creatingToken.value = false;
  }
}

function revokeToken(tok: ConnectTokenInfo) {
  if (!auth.token || !orgId.value) return;
  const dialog = DialogPlugin.confirm({
    header: t('settings.connectTokens.revoke'),
    body: t('settings.connectTokens.revokeConfirm'),
    confirmBtn: { content: t('settings.connectTokens.revoke'), theme: 'danger' },
    cancelBtn: t('common.cancel'),
    onConfirm: async () => {
      revokingTokenId.value = tok.id;
      try {
        await connectTokenApi.delete(auth.token!, orgId.value, tok.id);
        tokens.value = tokens.value.filter((x) => x.id !== tok.id);
        dialog.hide();
        MessagePlugin.success(t('settings.connectTokens.revoked'));
      } catch {
        MessagePlugin.error(t('settings.serverRegistry.removeFailed'));
      } finally {
        revokingTokenId.value = null;
      }
    },
  });
}

async function copyToken(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    MessagePlugin.success(t('settings.connectTokens.copied'));
  } catch {
    MessagePlugin.warning(t('settings.connectTokens.copyFailed'));
  }
}

onMounted(async () => {
  loadTokens();
  await loadServers();
  if (route.query.connect === '1' && orgId.value) {
    openCreate();
    const nextQuery = { ...route.query };
    delete nextQuery.connect;
    router.replace({ query: nextQuery });
  }
});

onBeforeUnmount(stopConnectPoll);
</script>

<template>
  <div class="registry-page">
    <t-breadcrumb class="breadcrumb">
      <t-breadcrumb-item @click="router.push('/dashboard')">{{
        t('breadcrumb.home')
      }}</t-breadcrumb-item>
      <t-breadcrumb-item>{{ t('settings.serverRegistry.title') }}</t-breadcrumb-item>
    </t-breadcrumb>

    <div class="page-header">
      <div>
        <h1 class="page-title">{{ t('settings.serverRegistry.title') }}</h1>
        <p class="page-desc">{{ t('settings.serverRegistry.desc') }}</p>
        <p class="page-hint">{{ t('settings.serverRegistry.cleanupHint') }}</p>
      </div>
      <t-button variant="outline" :loading="loadingServers" @click="loadServers">
        {{ t('settings.serverRegistry.refresh') }}
      </t-button>
    </div>

    <section v-if="orgId" class="registry-panel">
      <div class="panel-header">
        <div>
          <h2 class="panel-title">{{ t('settings.connectTokens.title') }}</h2>
          <p class="panel-desc">{{ t('settings.connectTokens.desc') }}</p>
        </div>
        <t-button theme="primary" variant="outline" @click="openCreate">
          {{ t('settings.connectTokens.create') }}
        </t-button>
      </div>

      <div v-if="loadingTokens" class="detail-loading">
        <t-loading size="small" />
      </div>
      <p v-else-if="!tokens.length" class="text-muted token-empty">
        {{ t('settings.connectTokens.empty') }}
      </p>
      <div v-else class="token-list">
        <div v-for="tok in tokens" :key="tok.id" class="token-row">
          <div class="token-main">
            <strong>{{ tok.label || t('settings.connectTokens.unlabeled') }}</strong>
            <span class="token-meta">
              {{ t('settings.connectTokens.colCreated') }}: {{ formatTimestamp(tok.created_at) }} ·
              {{ t('settings.connectTokens.colLastUsed') }}:
              {{
                tok.last_used_at
                  ? formatTimestamp(tok.last_used_at)
                  : t('settings.connectTokens.never')
              }}
            </span>
          </div>
          <t-button
            size="small"
            theme="danger"
            variant="text"
            :loading="revokingTokenId === tok.id"
            @click="revokeToken(tok)"
          >
            {{ t('settings.connectTokens.revoke') }}
          </t-button>
        </div>
      </div>
    </section>

    <section class="registry-panel">
      <div class="toolbar">
        <t-radio-group v-model="serverFilter" variant="default-filled">
          <t-radio-button v-for="option in filterOptions" :key="option.value" :value="option.value">
            {{ option.label }}
          </t-radio-button>
        </t-radio-group>
        <t-input
          v-model="keyword"
          class="toolbar-search"
          clearable
          :placeholder="t('settings.serverRegistry.searchPlaceholder')"
        />
      </div>

      <t-table
        class="server-table"
        row-key="id"
        size="small"
        hover
        :loading="loadingServers"
        :data="filteredServers"
        :columns="columns"
        :empty="t('settings.serverRegistry.empty')"
        table-layout="fixed"
      >
        <template #name="{ row }">
          <div class="server-name-cell">
            <strong>{{ row.name }}</strong>
            <span class="server-id">{{ row.id }}</span>
          </div>
        </template>

        <template #url="{ row }">
          <span class="mono mono-ellipsis" :title="row.url">{{ row.url }}</span>
        </template>

        <template #status="{ row }">
          <t-tag :theme="serverTheme(row.status)" variant="light" size="small">
            {{ statusLabel(row.status) }}
          </t-tag>
        </template>

        <template #version="{ row }">
          {{ row.version || '-' }}
        </template>

        <template #last_seen="{ row }">
          <div class="time-cell">
            <strong>{{ formatTimestampParts(row.last_seen).primary }}</strong>
            <span>{{ formatTimestampParts(row.last_seen).secondary }}</span>
          </div>
        </template>

        <template #registered_at="{ row }">
          <div class="time-cell">
            <strong>{{ formatTimestampParts(row.registered_at).primary }}</strong>
            <span>{{ formatTimestampParts(row.registered_at).secondary }}</span>
          </div>
        </template>

        <template #labels="{ row }">
          <div v-if="Object.keys(row.labels).length" class="label-list">
            <span
              v-for="(value, key) in row.labels"
              :key="key"
              class="label-chip"
              :title="`${key}=${value}`"
            >
              {{ key }}={{ value }}
            </span>
          </div>
          <span v-else class="text-muted">{{ t('settings.serverRegistry.noLabels') }}</span>
        </template>

        <template #actions="{ row }">
          <div class="action-group">
            <t-button size="small" variant="text" @click="openHealth(row)">
              {{ t('settings.serverRegistry.healthAction') }}
            </t-button>
            <t-button size="small" variant="text" @click="openMetrics(row)">
              {{ t('settings.serverRegistry.metricsAction') }}
            </t-button>
            <t-button
              v-if="row.status === 'offline'"
              size="small"
              theme="danger"
              variant="text"
              :loading="removingServerId === row.id"
              @click="removeServer(row)"
            >
              {{ t('settings.serverRegistry.removeAction') }}
            </t-button>
          </div>
        </template>
      </t-table>
    </section>

    <t-dialog
      v-model:visible="healthDialogVisible"
      :header="
        healthDialogServer
          ? `${t('settings.serverRegistry.healthDialog')} · ${healthDialogServer.name}`
          : t('settings.serverRegistry.healthDialog')
      "
      width="720px"
      destroy-on-close
    >
      <div v-if="healthLoading" class="detail-loading">
        <t-loading size="small" />
        <span>{{ t('settings.serverRegistry.loadingHealth') }}</span>
      </div>

      <template v-else-if="healthDialogServer && healthContent">
        <div class="dialog-summary">
          <t-tag :theme="healthContent.online ? 'success' : 'danger'" variant="light">
            {{
              healthContent.online
                ? t('settings.serverRegistry.healthOnline')
                : t('settings.serverRegistry.healthOffline')
            }}
          </t-tag>
        </div>
        <div class="detail-grid">
          <div class="detail-row">
            <span>{{ t('settings.serverRegistry.endpoint') }}</span>
            <strong>{{ healthContent.url || healthDialogServer.url }}</strong>
          </div>
          <div class="detail-row">
            <span>{{ t('settings.serverRegistry.lastSeen') }}</span>
            <strong>{{ formatTimestamp(healthDialogServer.last_seen) }}</strong>
          </div>
          <div v-if="healthContent.response" class="detail-row">
            <span>{{ t('settings.serverRegistry.response') }}</span>
            <strong>{{ healthContent.response }}</strong>
          </div>
          <div v-if="healthContent.error" class="detail-row">
            <span>{{ t('settings.serverRegistry.error') }}</span>
            <strong>{{ healthContent.error }}</strong>
          </div>
        </div>
        <div class="raw-toggle">
          <t-button size="small" variant="text" @click="healthRawOpen = !healthRawOpen">
            {{
              healthRawOpen
                ? t('settings.serverRegistry.hideRaw')
                : t('settings.serverRegistry.showRaw')
            }}
          </t-button>
        </div>
        <pre v-if="healthRawOpen" class="detail-pre">{{
          JSON.stringify(healthContent, null, 2)
        }}</pre>
      </template>
    </t-dialog>

    <t-dialog
      v-model:visible="metricsDialogVisible"
      :header="
        metricsDialogServer
          ? `${t('settings.serverRegistry.metricsDialog')} · ${metricsDialogServer.name}`
          : t('settings.serverRegistry.metricsDialog')
      "
      width="920px"
      destroy-on-close
    >
      <div v-if="metricsLoading" class="detail-loading">
        <t-loading size="small" />
        <span>{{ t('settings.serverRegistry.loadingMetrics') }}</span>
      </div>

      <template v-else>
        <div v-if="metricsParsed.length" class="metrics-table">
          <div class="metrics-table__head">
            <span>{{ t('settings.serverRegistry.metricName') }}</span>
            <span>{{ t('settings.serverRegistry.metricValue') }}</span>
            <span>{{ t('settings.serverRegistry.labels') }}</span>
          </div>
          <div
            v-for="sample in metricsParsed"
            :key="`${sample.name}-${sample.value}-${sample.labels.join('|')}`"
            class="metrics-table__row"
          >
            <span class="metrics-table__name">{{ sample.name }}</span>
            <strong class="metrics-table__value">{{ sample.value }}</strong>
            <span class="metrics-table__labels">
              {{
                sample.labels.length
                  ? sample.labels.join(', ')
                  : t('settings.serverRegistry.noLabels')
              }}
            </span>
          </div>
        </div>
        <div v-else class="detail-empty">{{ t('settings.serverRegistry.noMetrics') }}</div>

        <div class="raw-toggle">
          <t-button size="small" variant="text" @click="metricsRawOpen = !metricsRawOpen">
            {{
              metricsRawOpen
                ? t('settings.serverRegistry.hideRaw')
                : t('settings.serverRegistry.showRaw')
            }}
          </t-button>
        </div>
        <pre v-if="metricsRawOpen" class="detail-pre">{{ metricsRaw }}</pre>
      </template>
    </t-dialog>

    <t-dialog
      v-model:visible="createDialogVisible"
      :header="t('settings.connectTokens.create')"
      :confirm-btn="{ content: t('settings.connectTokens.create'), loading: creatingToken }"
      :cancel-btn="t('common.cancel')"
      width="480px"
      @confirm="confirmCreate"
    >
      <t-input v-model="newLabel" :placeholder="t('settings.connectTokens.labelPlaceholder')" />
    </t-dialog>

    <t-dialog
      v-model:visible="createdDialogVisible"
      :header="t('settings.connectTokens.createdTitle')"
      :cancel-btn="null"
      :confirm-btn="
        returnTo ? t('settings.connectTokens.backToForm') : t('settings.connectTokens.done')
      "
      width="720px"
      destroy-on-close
      @confirm="finishConnect"
      @close="finishConnect"
    >
      <t-alert
        theme="warning"
        :message="t('settings.connectTokens.createdWarning')"
        class="created-warn"
      />
      <div class="token-block">
        <code class="token-value">{{ createdToken }}</code>
        <t-button size="small" variant="outline" @click="copyToken(createdToken)">
          {{ t('settings.connectTokens.copy') }}
        </t-button>
      </div>
      <p class="use-hint">{{ t('settings.connectTokens.useHint') }}</p>
      <div class="token-block">
        <pre class="token-value token-command">{{ createdUsage }}</pre>
        <t-button size="small" variant="outline" @click="copyToken(createdUsage)">
          {{ t('settings.connectTokens.copy') }}
        </t-button>
      </div>
      <p class="use-hint">{{ t('settings.connectTokens.replaceHint') }}</p>
      <div class="connect-status" :class="{ 'is-online': connectedServer }">
        <t-icon :name="connectedServer ? 'check-circle-filled' : 'loading'" />
        <span>{{
          connectedServer
            ? t('settings.connectTokens.connected', { name: connectedServer.name })
            : t('settings.connectTokens.waiting')
        }}</span>
      </div>
    </t-dialog>
  </div>
</template>

<style scoped>
.registry-page {
  height: 100%;
  overflow-y: auto;
  padding: 24px;
  display: flex;
  flex-direction: column;
  gap: 18px;
}

.breadcrumb {
  margin-bottom: -4px;
}

.page-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
}

.page-title {
  margin: 0;
  font-size: 22px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.page-desc,
.page-hint {
  margin: 6px 0 0;
  font-size: 13px;
  line-height: 1.5;
  color: var(--ordo-text-secondary);
}

.registry-panel {
  background: var(--ordo-bg-panel);
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
  padding: 16px;
  overflow: hidden;
}

.panel-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 16px;
}

.panel-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.panel-desc {
  margin: 6px 0 0;
  font-size: 13px;
  line-height: 1.5;
  color: var(--ordo-text-secondary);
  max-width: 640px;
}

.token-empty {
  margin: 4px 0 0;
}

.token-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.token-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 14px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-xl);
}

.token-main {
  display: grid;
  gap: 3px;
  min-width: 0;
}

.token-main strong {
  font-size: 13px;
  color: var(--ordo-text-primary);
}

.token-meta {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.created-warn {
  margin-bottom: 14px;
}

.token-block {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 8px;
}

.token-value {
  flex: 1;
  padding: 8px 12px;
  border-radius: 6px;
  background: var(--ordo-bg-app);
  border: 1px solid var(--ordo-border-color);
  font-family: var(--ordo-font-mono);
  font-size: 12.5px;
  color: var(--ordo-text-primary);
  word-break: break-all;
}

.token-command {
  margin: 0;
  white-space: pre;
  word-break: normal;
  overflow-x: auto;
}

.connect-status {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 12px;
  padding: 10px 12px;
  border-radius: 6px;
  background: var(--ordo-bg-app);
  font-size: 13px;
  color: var(--ordo-text-secondary);
}

.connect-status.is-online {
  color: var(--td-success-color);
}

.use-hint {
  margin: 14px 0 8px;
  font-size: 13px;
  color: var(--ordo-text-secondary);
}

.toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 16px;
}

.toolbar-search {
  width: 320px;
}

.server-name-cell {
  display: grid;
  gap: 4px;
  min-width: 0;
}

.server-name-cell strong {
  display: block;
  line-height: 1.35;
  white-space: normal;
  word-break: break-word;
}

.server-id,
.mono,
.text-muted {
  color: var(--ordo-text-secondary);
  font-size: 12px;
}

.server-id,
.mono {
  font-family: var(--ordo-font-mono);
}

.server-id {
  display: block;
  white-space: normal;
  word-break: break-all;
  overflow-wrap: anywhere;
  line-height: 1.35;
}

.mono-ellipsis {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.time-cell {
  display: grid;
  gap: 2px;
  line-height: 1.25;
}

.time-cell strong {
  font-size: 12px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.time-cell span {
  font-size: 11px;
  color: var(--ordo-text-secondary);
}

.label-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  max-height: 48px;
  overflow: hidden;
}

.label-chip {
  max-width: 100%;
  padding: 3px 8px;
  border-radius: 999px;
  background: var(--ordo-bg-item-hover);
  color: var(--ordo-text-secondary);
  font-size: 11px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.action-group {
  display: flex;
  justify-content: flex-end;
  gap: 4px;
  white-space: nowrap;
}

:deep(.server-table .t-table__content) {
  overflow-x: auto;
}

:deep(.server-table td),
:deep(.server-table th) {
  vertical-align: middle;
}

:deep(.server-table tbody td:first-child) {
  overflow: visible;
}

:deep(.server-table tbody td:first-child .cell) {
  display: block;
  overflow: visible;
  white-space: normal;
  text-overflow: clip;
  word-break: break-word;
  line-height: 1.4;
}

:deep(.server-table .t-table__fixed-right),
:deep(.server-table .t-table__fixed-right-last) {
  background: var(--ordo-bg-panel);
}

:deep(.server-table .t-table__fixed-right-first::before) {
  box-shadow: -10px 0 16px -14px rgba(15, 23, 42, 0.28);
}

.dialog-summary {
  margin-bottom: 16px;
}

.detail-loading,
.detail-empty {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.detail-grid {
  display: grid;
  gap: 12px;
}

.detail-row {
  display: flex;
  justify-content: space-between;
  gap: 16px;
  padding-bottom: 10px;
  border-bottom: 1px solid var(--ordo-border-light);
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.detail-row strong {
  color: var(--ordo-text-primary);
  text-align: right;
  word-break: break-word;
}

.raw-toggle {
  margin-top: 14px;
}

.detail-pre {
  margin: 12px 0 0;
  padding: 14px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-app);
  border: 1px solid var(--ordo-border-color);
  font-size: 12px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 320px;
  overflow: auto;
}

.metrics-table {
  display: grid;
  gap: 8px;
}

.metrics-table__head,
.metrics-table__row {
  display: grid;
  grid-template-columns: minmax(220px, 1.4fr) minmax(120px, 0.8fr) minmax(260px, 1fr);
  gap: 12px;
  align-items: start;
}

.metrics-table__head {
  padding: 0 12px 6px;
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.metrics-table__row {
  padding: 10px 12px;
  border-radius: var(--ordo-radius-xl);
  background: var(--ordo-bg-app);
  border: 1px solid var(--ordo-border-color);
  font-size: 12px;
}

.metrics-table__name {
  font-family: var(--ordo-font-mono);
  color: var(--ordo-text-primary);
}

.metrics-table__value {
  color: var(--ordo-accent);
}

.metrics-table__labels {
  color: var(--ordo-text-secondary);
}

@media (max-width: 960px) {
  .toolbar {
    flex-direction: column;
    align-items: stretch;
  }

  .toolbar-search {
    width: 100%;
  }

  .action-group {
    justify-content: flex-start;
    flex-wrap: wrap;
  }
}
</style>
