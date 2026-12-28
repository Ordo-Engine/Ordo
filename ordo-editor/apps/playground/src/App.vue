<script setup lang="ts">
import {
  computed,
  defineAsyncComponent,
  nextTick,
  onBeforeUnmount,
  onMounted,
  provide,
  ref,
  watch,
} from 'vue';
import {
  Activity,
  ArrowUpRight,
  Braces,
  BookOpen,
  Box,
  Bug,
  Check,
  ChevronDown,
  CircleDollarSign,
  Copy,
  Download,
  FileCode2,
  FilePlus2,
  Files,
  FileSpreadsheet,
  FolderOpen,
  GitFork,
  Globe,
  Layers3,
  ListTree,
  Menu,
  Moon,
  PanelRight,
  Play,
  Plus,
  Redo2,
  RotateCcw,
  Save,
  Share2,
  ShieldCheck,
  Sun,
  Tags,
  Trash2,
  Truck,
  Undo2,
  Upload,
  X,
} from '@lucide/vue';
import { LOCALE_KEY, OrdoDecisionTable } from '@ordo-engine/editor-vue';
import {
  convertToEngineFormat,
  downloadFile,
  downloadBinaryFile,
  isSupportedHitPolicy,
  type ExecutionOptions,
  type RuleSet,
  type SchemaField,
} from '@ordo-engine/editor-core';
import { compile_ruleset } from '@ordo-engine/wasm';
import { getPreference, lang, setPreference, t } from './locale';
import { useWorkbench, type View } from './composables/useWorkbench';
import { asDraft, readDocument, serialize, sharePayload, type Draft } from './documents';
import { buildShareUrl } from './utils/share';
import { errorText, decisive } from './decision';
import { exampleName } from './scenarios';
import RuleForm from './components/RuleForm.vue';
import FlowCanvas from './components/FlowCanvas.vue';
import InputEditor from './components/InputEditor.vue';
import ResultPanel from './components/ResultPanel.vue';
const DebugTools = defineAsyncComponent(() => import('./components/DebugTools.vue'));

provide(LOCALE_KEY, lang);
const api = useWorkbench(t);
const {
  active,
  files,
  view,
  detail,
  drawer,
  error,
  toast,
  busy,
  result,
  compiled,
  canvasTrace,
  changed,
} = api;
const theme = ref(getPreference('theme') === 'dark' ? 'dark' : 'light');
const version = __WASM_VERSION__;
const logo = import.meta.env.BASE_URL + 'apple-touch-icon.png';
const examples = computed(() => files.value.filter((f) => f.sample));
const personal = computed(() => files.value.filter((f) => !f.sample));
const icons = [CircleDollarSign, ShieldCheck, Activity, Tags, Truck];
const title = (file: Draft) => (file.sample ? exampleName(file.sample, t) : file.name);
const tableLayouts = new Map<
  string,
  { direction: 'LR' | 'RL' | 'TB' | 'BT'; style: 'bezier' | 'step' }
>();
const trial = computed(() => view.value === 'trial');
const isTable = computed(() => !!active.value.decisionTable);
const tabs = computed(() => {
  const items: { id: View; label: string; icon: typeof ListTree }[] = [];
  if (active.value.sample && !isTable.value)
    items.push({ id: 'trial', label: t('试算', 'Try it', '試算'), icon: Layers3 });
  if (isTable.value)
    items.push({
      id: 'table',
      label: t('决策表', 'Decision table', '決策表'),
      icon: FileSpreadsheet,
    });
  else items.push({ id: 'form', label: t('规则表单', 'Form', '規則表單'), icon: ListTree });
  items.push(
    { id: 'flow', label: t('流程图', 'Flow', '流程圖'), icon: GitFork },
    { id: 'json', label: 'JSON', icon: Braces },
    { id: 'debug', label: t('调试', 'Debug', '除錯'), icon: Bug }
  );
  return items;
});
const suggestions = computed(() => {
  function flatten(
    fields: SchemaField[],
    prefix = '$'
  ): Array<{ path: string; label: string; type: string }> {
    return fields.flatMap((f) => {
      const path = prefix + '.' + f.name;
      return [{ path, label: f.name, type: f.type }, ...flatten(f.fields ?? [], path)];
    });
  }
  return flatten(active.value.ruleset.config.inputSchema ?? []);
});
const json = computed(() => serialize(active.value));
const row = computed(() => {
  if (!isTable.value || !result.value) return null;
  const index = decisive(result.value.current, t)?.branchIndex;
  return index != null && index >= 0 ? index + 1 : null;
});
const actions = ref<HTMLDialogElement>();
const picker = ref<HTMLInputElement>();
const resultArea = ref<HTMLElement>();
const editName = ref('');
const pendingDelete = ref('');
const link = ref('');
const modalError = ref('');
type Panel = 'files' | 'save' | 'export' | 'share' | 'remove' | 'reset' | 'new' | 'mobile';
const panel = ref<Panel>('files');
const panelName = computed(
  () =>
    ({
      files: t('打开文件', 'Open file', '開啟檔案'),
      save: t('保存到此浏览器', 'Save in this browser', '儲存到這個瀏覽器'),
      export: t('导出规则', 'Export rule', '匯出規則'),
      share: t('分享规则副本', 'Share a copy', '分享規則副本'),
      remove: t('移除文件', 'Remove file', '移除檔案'),
      reset: t('恢复原始规则和输入？', 'Restore the rule and input?', '還原原始規則和輸入？'),
      new: t('新建文件', 'New file', '新增檔案'),
      mobile: t('文件与设置', 'Files & preferences', '檔案和設定'),
    })[panel.value]
);
function dismiss() {
  actions.value?.close();
  modalError.value = '';
}
function dialog(p: Panel) {
  panel.value = p;
  modalError.value = '';
  if (p === 'save')
    editName.value = active.value.name.replace(/\.ordo$/i, '') + ' ' + t('副本', 'copy', '副本');
  if (p === 'share') {
    try {
      link.value = buildShareUrl(sharePayload(active.value)) ?? '';
    } catch {
      link.value = '';
    }
  }
  if (!actions.value?.open) actions.value?.showModal();
  nextTick(() => actions.value?.querySelector<HTMLInputElement>('[autofocus]')?.focus());
}
// A previous run scrolls results into view on phones. Do not leave the new
// document's first controls behind the sticky toolbar.
watch(
  [() => active.value.id, view],
  () => {
    if (window.matchMedia('(max-width: 860px)').matches) window.scrollTo({ top: 0 });
    else document.querySelector('.workspace > main')?.scrollTo({ top: 0 });
  },
  { flush: 'post' }
);
function select(id: string) {
  dismiss();
  api.select(id);
}
function create(table: boolean) {
  dismiss();
  api.create(table);
}
function save() {
  const name = editName.value.trim();
  if (!name) return;
  if (active.value.decisionTable && !isSupportedHitPolicy(active.value.decisionTable.hitPolicy)) {
    modalError.value = t(
      '没有保存：这里的决策表只支持“首次匹配”，请先改命中策略。',
      'Not saved: tables here only support First Match. Change the hit policy first.',
      '沒有儲存：這裡的決策表只支援「首次匹配」，請先改命中策略。'
    );
    return;
  }
  try {
    api.save(name.replace(/\.ordo$/i, '') + '.ordo');
    dismiss();
    toast.value = t(
      '副本已保存到此浏览器。',
      'Copy saved in this browser.',
      '副本已儲存到此瀏覽器。'
    );
  } catch {
    modalError.value = t(
      '浏览器存储不可用或已满，请导出文件。',
      'Browser storage is full or unavailable. Export a file instead.',
      '儲存空間已滿或不可用，請匯出檔案。'
    );
  }
}
function remove() {
  try {
    api.close(pendingDelete.value);
    dismiss();
  } catch {
    modalError.value = t('无法移除此文件。', 'Could not remove this file.', '無法移除此檔案。');
  }
}
function reset() {
  if (changed.value && !active.value.sample) {
    dialog('reset');
    return;
  }
  api.reset();
}
function changeView(mode: View) {
  view.value = mode;
  if (mode === 'flow' || mode === 'table' || mode === 'debug') drawer.value = false;
  if (mode === 'form' || mode === 'trial') drawer.value = true;
}
function setRule(rule: RuleSet) {
  if (active.value.decisionTable) return;
  api.changeRule(rule);
}
function openPicker() {
  dismiss();
  picker.value?.click();
}
async function importFile(file: File | undefined) {
  if (!file) return;
  try {
    const text = await file.text();
    if (text.startsWith('ORDO') || text.includes('\u0000'))
      throw Error(
        t(
          '二进制文件无法编辑，请导入 JSON 或 YAML。',
          'Use an editable JSON or YAML file instead of a compiled binary.',
          '二進位檔無法編輯，請匯入 JSON 或 YAML。'
        )
      );
    const doc = readDocument(text);
    api.open(asDraft(doc, file.name.replace(/(\.ordo)?\.(json|ya?ml)$/i, '.ordo')));
    toast.value = t('已导入为独立副本。', 'Imported as a separate copy.', '已匯入為獨立副本。');
  } catch (e) {
    dialog('files');
    modalError.value =
      t('导入失败，请检查规则文件。', 'Check your rule file. ', '匯入失敗，請檢查規則檔。') +
      errorText(e);
  } finally {
    if (picker.value) picker.value.value = '';
  }
}
async function exportFile(format: 'json' | 'yaml' | 'binary') {
  try {
    const base =
      (active.value.ruleset.config.name || 'rule').replace(/[/\\:*?"<>|]/g, '-') +
      '-' +
      (active.value.ruleset.config.version || '1.0.0') +
      '.ordo';
    if (format === 'binary') {
      if (!compiled.value.rules) throw Error(compiled.value.issue);
      const bytes = await compile_ruleset(
        JSON.stringify(convertToEngineFormat(compiled.value.rules))
      );
      downloadBinaryFile(bytes, base);
    } else
      downloadFile(
        serialize(active.value, format),
        base + '.' + format,
        format === 'json' ? 'application/json' : 'application/yaml'
      );
    dismiss();
  } catch (e) {
    modalError.value = t('导出失败。', 'Export failed. ', '匯出失敗。') + errorText(e);
  }
}
async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    dismiss();
    toast.value = t('已复制', 'Copied', '已複製');
  } catch {
    const msg = t(
      '请选中文字后手动复制。',
      'Select and copy the text manually.',
      '請選取文字後手動複製。'
    );
    if (actions.value?.open) modalError.value = msg;
    else toast.value = msg;
  }
}
async function run(opts?: ExecutionOptions) {
  if (view.value === 'debug') view.value = isTable.value ? 'table' : 'form';
  drawer.value = true;
  const file = active.value;
  await api.execute(opts);
  await nextTick();
  if (file !== active.value || busy.value) return;
  if (window.matchMedia('(max-width: 860px)').matches) {
    resultArea.value?.scrollIntoView({ block: 'start' });
  } else {
    resultArea.value?.closest('.inspector')?.scrollTo({ top: 0 });
  }
}
function replay(input: string) {
  active.value.input = input;
  detail.value = 'result';
  toast.value = t(
    '已载入历史输入，点击运行重新计算。',
    'Input loaded. Run again to recalculate.',
    '已載入歷史輸入，請重新執行。'
  );
}
function toggleTheme() {
  theme.value = theme.value === 'dark' ? 'light' : 'dark';
}
function handleKey(e: KeyboardEvent) {
  if (actions.value?.open || !(e.ctrlKey || e.metaKey)) return;
  if (e.key === 'Enter' && view.value !== 'debug') {
    e.preventDefault();
    if (!busy.value) void run();
    return;
  }
  if (e.key.toLowerCase() === 's') {
    e.preventDefault();
    dialog('save');
    return;
  }
  if ((e.target as HTMLElement)?.closest('input,textarea,select,[contenteditable]')) return;
  if (e.key.toLowerCase() === 'z') {
    e.preventDefault();
    api.travel(e.shiftKey ? 'redo' : 'undo');
  }
}
function markRow(root: HTMLElement, { value }: { value: number | null }) {
  root.querySelectorAll('tbody .ordo-decision-table__row').forEach((element, i) => {
    element.classList.toggle('wasm-hit', i + 1 === value);
  });
}
const vMatch = { mounted: markRow, updated: markRow };
let timer: ReturnType<typeof setTimeout>;
watch(toast, (s) => {
  clearTimeout(timer);
  if (s) timer = setTimeout(() => (toast.value = ''), 3600);
});
watch(
  theme,
  (v) => {
    document.documentElement.dataset.ordoTheme = v;
    setPreference('theme', v);
  },
  { immediate: true }
);
watch(lang, () => api.localize());
watch(
  lang,
  (language) => {
    document.documentElement.lang = language;
    document.title = t('Ordo 演练场', 'Ordo Playground', 'Ordo 演練場');
    setPreference('language', language);
  },
  { immediate: true }
);
onMounted(() => {
  api.start();
  window.addEventListener('keydown', handleKey);
  window.addEventListener('hashchange', api.restoreLink);
});
onBeforeUnmount(() => {
  clearTimeout(timer);
  window.removeEventListener('keydown', handleKey);
  window.removeEventListener('hashchange', api.restoreLink);
});
</script>
<template>
  <div
    class="workbench"
    @dragover.prevent
    @drop.prevent="importFile($event.dataTransfer?.files[0])"
  >
    <header class="mast">
      <a class="brand" href="https://www.ordoengine.com/" target="_blank" rel="noopener"
        ><img :src="logo" alt="" />Ordo</a
      >
      <strong class="product">{{ t('演练场', 'Playground', '演練場') }}</strong>
      <div class="spacer"></div>
      <div class="actions desktop-actions">
        <button @click="openPicker"><Upload />{{ t('导入', 'Import', '匯入') }}</button>
        <button @click="dialog('save')">
          <Save />{{ t('本地保存', 'Save locally', '儲存副本') }}
        </button>
        <button @click="dialog('export')"><Download />{{ t('导出', 'Export', '匯出') }}</button>
        <button @click="dialog('share')"><Share2 />{{ t('分享', 'Share', '分享') }}</button>
        <span class="separator"></span>
        <a
          :href="'https://docs.ordoengine.com/' + (lang === 'en' ? 'en' : 'zh') + '/'"
          target="_blank"
          rel="noopener"
          ><BookOpen />{{ t('文档', 'Docs', '文件') }}<ArrowUpRight
        /></a>
      </div>
      <label class="language"
        ><Globe /><select v-model="lang" aria-label="Language / 语言">
          <option value="zh-CN">简体中文</option>
          <option value="zh-TW">繁體中文</option>
          <option value="en">English</option></select
        ><ChevronDown
      /></label>
      <button
        class="icon-button desktop-theme"
        :aria-label="t('切换主题', 'Toggle theme', '切換主題')"
        :title="t('切换主题', 'Toggle theme', '切換主題')"
        @click="toggleTheme"
      >
        <Sun v-if="theme === 'dark'" /><Moon v-else />
      </button>
      <button
        class="icon-button mobile-only"
        :aria-label="t('文件与设置', 'Files & preferences', '檔案和設定')"
        @click="dialog('mobile')"
      >
        <Menu />
      </button>
      <input
        type="file"
        ref="picker"
        hidden
        accept=".json,.yaml,.yml,.ordo"
        @change="importFile(($event.target as HTMLInputElement).files?.[0])"
      />
    </header>
    <div class="workspace" :class="{ 'is-trial': trial }">
      <aside class="library">
        <h2>{{ t('示例规则', 'Examples', '範例規則') }}</h2>
        <button
          v-for="(file, i) in examples"
          :key="file.id"
          :aria-current="active.id === file.id"
          @click="select(file.id)"
        >
          <component :is="icons[i]" /><span>{{ title(file) }}</span
          ><i v-if="file.undo.length"></i>
        </button>
        <div class="pane-title">
          <h2>{{ t('我的文件', 'My files', '我的檔案') }}</h2>
          <button
            class="icon-button"
            :aria-label="t('新建文件', 'New file', '新增檔案')"
            @click="dialog('new')"
          >
            <Plus />
          </button>
        </div>
        <button
          v-for="file in personal"
          :key="file.id"
          :aria-current="active.id === file.id"
          @click="select(file.id)"
          :title="file.name"
        >
          <FileSpreadsheet v-if="file.decisionTable" /><FileCode2 v-else /><span>{{
            file.name
          }}</span
          ><i v-if="file.undo.length"></i>
        </button>
        <button class="new-file" @click="dialog('new')">
          <FilePlus2 />{{ t('新建文件', 'New file', '新增檔案') }}
        </button>
        <button v-if="personal.length" @click="dialog('files')">
          <Files />{{ t('管理文件', 'Manage files', '管理檔案') }}
        </button>
        <div class="library-foot">
          <span><Box />WASM {{ version }}</span
          >{{ t('默认在浏览器运行', 'Runs locally by default', '預設於瀏覽器執行') }}
        </div>
      </aside>
      <main :class="{ advanced: !trial }">
        <div class="document-heading">
          <button
            class="file-title"
            @click="dialog('files')"
            :title="t('切换文件', 'Switch file', '切換檔案')"
          >
            <FolderOpen v-if="!trial" />
            <h1>{{ title(active) }}</h1>
            <ChevronDown />
          </button>
          <span v-if="active.sample" class="sample-tag">{{
            t('模拟数据', 'Sample data', '模擬資料')
          }}</span>
          <span v-else class="sample-tag">{{
            active.saved && !changed
              ? t('本地副本', 'Local copy', '本機副本')
              : t('未保存', 'Unsaved', '未儲存')
          }}</span>
          <div class="spacer"></div>
          <div class="actions edits">
            <button
              class="icon-button"
              :disabled="!active.undo.length"
              :aria-label="t('撤销', 'Undo', '復原')"
              :title="t('撤销', 'Undo', '復原')"
              @click="api.travel('undo')"
            >
              <Undo2 />
            </button>
            <button
              class="icon-button"
              :disabled="!active.redo.length"
              :aria-label="t('重做', 'Redo', '重做')"
              :title="t('重做', 'Redo', '重做')"
              @click="api.travel('redo')"
            >
              <Redo2 />
            </button>
          </div>
          <button class="reset" @click="reset">
            <RotateCcw />{{ t('重置', 'Reset', '重設') }}
          </button>
          <button
            v-if="view !== 'debug'"
            class="primary run"
            :disabled="busy"
            @click="run()"
            :title="t('运行', 'Run', '執行') + ' (Ctrl / ⌘ + Enter)'"
          >
            <Play fill="currentColor" />{{
              busy
                ? t('运行中', 'Running', '執行中')
                : active.sample
                  ? t('运行对比', 'Compare', '執行比較')
                  : t('运行', 'Run', '執行')
            }}
          </button>
        </div>
        <div class="workspace-tabs">
          <div class="tabs">
            <button
              v-for="tab in tabs"
              :key="tab.id"
              :aria-pressed="view === tab.id"
              @click="changeView(tab.id)"
            >
              <component :is="tab.icon" />{{ tab.label }}
            </button>
          </div>
          <button
            v-if="!trial && view !== 'debug'"
            class="drawer-toggle"
            :aria-expanded="drawer"
            @click="drawer = !drawer"
          >
            <PanelRight />{{ t('输入与结果', 'Input & results', '輸入與結果') }}
          </button>
        </div>
        <div
          class="workarea"
          :key="active.id"
          :class="{ withDrawer: drawer && !trial && view !== 'debug' }"
        >
          <InputEditor
            v-if="trial"
            :sample="active.sample"
            :rules="active.ruleset"
            :input="active.input"
            :initial="active.initial"
            @input="active.input = $event"
            @rules="setRule"
          />
          <div v-else class="editor" :class="'mode-' + view">
            <RuleForm
              v-if="view === 'form'"
              :rules="active.ruleset"
              :suggestions="suggestions"
              @edit="setRule"
            />
            <template v-else-if="view === 'flow'">
              <div v-if="isTable" class="table-note">
                {{
                  t(
                    '此流程由决策表生成，请回到表格编辑。',
                    'Generated from the table. Edit in the table view.',
                    '此流程由決策表產生，請回到表格編輯。'
                  )
                }}
              </div>
              <FlowCanvas
                v-if="compiled.rules"
                :preferences="tableLayouts.get(active.id)"
                @layout="tableLayouts.set(active.id, $event)"
                :rules="compiled.rules"
                :suggestions="suggestions"
                :table="isTable"
                :trace="canvasTrace"
                @edit="setRule"
              />
              <p class="error-state" v-else>{{ compiled.issue }}</p>
            </template>
            <template v-else-if="view === 'table' && active.decisionTable">
              <div class="table-note" v-if="row">
                <Check />{{ t('命中第', 'Matched row', '符合第') }} {{ row }}
                {{ t('行', '', '列') }} · {{ result?.current.result.code }}
              </div>
              <OrdoDecisionTable
                v-match="row"
                :model-value="active.decisionTable"
                :schema="active.ruleset.config.inputSchema"
                @update:model-value="api.changeTable"
                @show-as-flow="changeView('flow')"
              />
            </template>
            <template v-else-if="view === 'json'">
              <div class="pane-title">
                <h2>{{ t('规则 JSON', 'Rule JSON', '規則 JSON') }}</h2>
                <button class="outline" @click="copyText(json)">
                  <Copy />{{ t('复制', 'Copy', '複製') }}
                </button>
              </div>
              <pre tabindex="0">{{ json }}</pre>
            </template>
            <DebugTools
              v-else-if="view === 'debug'"
              :sample="active.sample"
              :rules="compiled.rules"
              :input="active.input"
              :busy="busy"
              @remote="run"
            />
          </div>
          <div
            v-if="trial || (drawer && view !== 'debug')"
            class="inspector"
            :class="{ narrow: !trial }"
          >
            <InputEditor
              v-if="!trial"
              compact
              :sample="active.sample"
              :rules="active.ruleset"
              :input="active.input"
              :initial="active.initial"
              @input="active.input = $event"
              @rules="setRule"
            />
            <div ref="resultArea" class="result-area">
              <ResultPanel
                :compact="!trial"
                :sample="active.sample"
                :entry="result"
                :history="active.history"
                :problem="error || compiled.issue"
                :busy="busy"
                :detail="detail"
                @tab="detail = $event"
                @flow="changeView('flow')"
                @load="replay"
                @clear="active.history = []"
                @run="run()"
              />
            </div>
          </div>
        </div>
        <div class="trial-foot" v-if="trial">
          <span
            ><ShieldCheck />{{
              active.sample === 'refund'
                ? t(
                    '仅模拟判定，不会发起真实退款。',
                    'Simulation only. No refunds are issued.',
                    '僅模擬判定，不會實際退款。'
                  )
                : t(
                    '本地试算，不会提交业务操作。',
                    'Local simulation only.',
                    '本機試算，不會送出實際操作。'
                  )
            }}</span
          ><span>Ctrl / ⌘ + Enter · {{ t('运行', 'Run', '執行') }}</span>
        </div>
      </main>
    </div>
    <div v-if="toast" class="toast" role="status">
      {{ toast }}<button @click="toast = ''" :aria-label="t('关闭', 'Close', '關閉')"><X /></button>
    </div>
    <dialog ref="actions" @click.self="dismiss" class="pg-dialog">
      <div class="modal">
        <div class="pane-title">
          <h2>{{ panelName }}</h2>
          <button class="icon-button" @click="dismiss" :aria-label="t('关闭', 'Close', '關閉')">
            <X />
          </button>
        </div>
        <p v-if="modalError" class="error-state" role="alert">{{ modalError }}</p>
        <div v-if="panel === 'files'" class="file-picker">
          <div v-for="(f, i) in files" :key="f.id" class="actions">
            <button @click="select(f.id)" :aria-current="active.id === f.id">
              <component :is="f.sample ? icons[i] : FileCode2" />{{ title(f)
              }}<Check v-if="active.id === f.id" />
            </button>
            <button
              v-if="!f.sample"
              class="icon-button"
              :aria-label="t('移除', 'Remove', '移除') + ' ' + f.name"
              @click="
                pendingDelete = f.id;
                dialog('remove');
              "
            >
              <Trash2 />
            </button>
          </div>
          <div class="actions">
            <button class="outline" @click="dialog('new')">
              <Plus />{{ t('新建', 'New', '新增') }}</button
            ><button class="outline" @click="openPicker">
              <Upload />{{ t('导入', 'Import', '匯入') }}
            </button>
          </div>
        </div>
        <div v-if="panel === 'new'" class="options">
          <button @click="create(false)">
            <GitFork />{{ t('新建流程规则', 'New flow', '新增流程規則') }}
          </button>
          <button @click="create(true)">
            <FileSpreadsheet />{{ t('新建决策表', 'New decision table', '新增決策表') }}
          </button>
          <button @click="openPicker">
            <Upload />{{ t('导入规则', 'Import rules', '匯入規則') }} · JSON / YAML
          </button>
        </div>
        <div v-if="panel === 'export'" class="options">
          <button @click="exportFile('json')">
            <Braces />JSON · {{ t('可编辑', 'Editable', '可編輯') }}
          </button>
          <button @click="exportFile('yaml')">
            <FileCode2 />YAML · {{ t('可编辑', 'Editable', '可編輯') }}
          </button>
          <button @click="exportFile('binary')">
            <Box />.ordo · {{ t('编译为二进制', 'Compile binary', '編譯為二進位') }}
          </button>
        </div>
        <div v-if="panel === 'share'">
          <template v-if="link"
            ><p>
              {{
                t(
                  '链接中包含完整规则，不含试算输入和历史。请勿分享敏感规则。',
                  'The link includes the entire rule, without test input or history. Keep sensitive rules private.',
                  '連結包含完整規則，不含輸入和歷史，請勿分享敏感資料。'
                )
              }}
            </p>
            <input
              class="box"
              readonly
              :value="link"
              aria-label="URL"
              @focus="($event.target as HTMLInputElement).select()"
            />
            <button class="primary" @click="copyText(link)">
              <Copy />{{ t('复制链接', 'Copy link', '複製連結') }}
            </button></template
          >
          <p v-else>
            {{
              t(
                '规则太大，无法用链接分享。请导出文件。',
                'Too large for a link. Export a file instead.',
                '規則太大，請改為匯出檔案。'
              )
            }}
          </p>
        </div>
        <form v-if="panel === 'save'" @submit.prevent="save">
          <p>
            {{
              t(
                '将规则和当前输入保存为新副本。只在此浏览器可用。',
                'Save the rule and input as a new copy in this browser.',
                '將規則與輸入另存為副本，僅供此瀏覽器使用。'
              )
            }}
          </p>
          <input
            autofocus
            class="box"
            required
            maxlength="96"
            v-model="editName"
            :aria-label="t('文件名', 'Filename', '檔名')"
          />
          <button class="primary" :disabled="!editName.trim()">
            {{ t('保存副本', 'Save copy', '儲存副本') }}
          </button>
        </form>
        <div v-if="panel === 'remove' || panel === 'reset'">
          <p>
            {{
              panel === 'remove'
                ? t(
                    '将从浏览器移除此文件和它的本地副本。',
                    'Remove this file and its local copy from the browser.',
                    '將從瀏覽器移除此檔案及本機副本。'
                  )
                : t('未保存的修改会丢失。', 'Unsaved edits will be lost.', '未儲存的修改將遺失。')
            }}
          </p>
          <div class="actions">
            <button class="outline" @click="dismiss">{{ t('取消', 'Cancel', '取消') }}</button
            ><button
              class="primary"
              @click="panel === 'remove' ? remove() : (api.reset(), dismiss())"
            >
              {{ panel === 'remove' ? t('移除', 'Remove', '移除') : t('重置', 'Reset', '重設') }}
            </button>
          </div>
        </div>
        <div v-if="panel === 'mobile'" class="options">
          <button @click="dialog('files')">
            <FolderOpen />{{ t('切换文件', 'Open file', '切換檔案') }}
          </button>
          <button @click="dialog('new')">
            <Plus />{{ t('新建或导入', 'New or import', '新增或匯入') }}
          </button>
          <button @click="dialog('save')">
            <Save />{{ t('本地保存', 'Save locally', '儲存副本') }}
          </button>
          <button @click="dialog('export')"><Download />{{ t('导出', 'Export', '匯出') }}</button>
          <button @click="dialog('share')"><Share2 />{{ t('分享', 'Share', '分享') }}</button>
          <button @click="toggleTheme">
            <Moon />{{ t('切换主题', 'Toggle theme', '切換主題') }}
          </button>
          <div class="actions">
            <button
              :disabled="!active.undo.length"
              @click="
                api.travel('undo');
                dismiss();
              "
            >
              <Undo2 />{{ t('撤销', 'Undo', '復原') }}</button
            ><button
              :disabled="!active.redo.length"
              @click="
                api.travel('redo');
                dismiss();
              "
            >
              <Redo2 />{{ t('重做', 'Redo', '重做') }}
            </button>
          </div>
          <a
            :href="'https://docs.ordoengine.com/' + (lang === 'en' ? 'en' : 'zh') + '/'"
            target="_blank"
            rel="noopener"
            ><BookOpen />{{ t('文档', 'Docs', '文件') }}</a
          >
        </div>
      </div>
    </dialog>
  </div>
</template>
