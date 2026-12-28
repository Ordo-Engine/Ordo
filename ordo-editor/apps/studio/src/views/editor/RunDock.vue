<script setup lang="ts">
/**
 * RunDock — run the open draft next to the rule being edited.
 * After the first run it re-runs whenever the rule or the input changes, so the
 * result on screen always belongs to the rule on screen.
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { RuleExecutor, type RuleSet } from '@ordo-engine/editor-core';
import type { ExecutionTraceData } from '@ordo-engine/editor-vue';
import type { FactDataType } from '@/api/types';

export interface RunField {
  name: string;
  dataType: FactDataType;
}

const props = defineProps<{
  /** Identifies the rule; inputs are kept per rule. */
  name: string;
  ruleset: RuleSet | null;
  /** Published snapshot to compare with, when there is one. */
  published?: RuleSet | null;
  publishedVersion?: string;
  fields: RunField[];
  problem?: string | null;
  busy?: boolean;
  canSaveCase?: boolean;
}>();

const emit = defineEmits<{
  close: [];
  trace: [trace: ExecutionTraceData | null];
  'show-flow': [];
  'save-case': [payload: { input: Record<string, unknown>; code: string }];
}>();

const { t } = useI18n();
const executor = new RuleExecutor();

interface Outcome {
  code: string;
  message: string;
  output: unknown;
  path: string[];
}

const inputs = ref<Record<string, string>>({});
const asJson = ref(false);
const outcome = ref<Outcome | null>(null);
const online = ref<Outcome | null>(null);
const failure = ref('');
const running = ref(false);
const live = ref(false);

function sample(type: FactDataType): unknown {
  if (type === 'number') return 0;
  if (type === 'boolean') return false;
  return '';
}

function assign(target: Record<string, any>, path: string, value: unknown) {
  const keys = path.split('.');
  const last = keys.pop()!;
  let node = target;
  for (const key of keys) {
    if (!node[key] || typeof node[key] !== 'object') node[key] = {};
    node = node[key];
  }
  node[last] = value;
}

function defaultInput() {
  const value: Record<string, unknown> = {};
  for (const field of props.fields) assign(value, field.name, sample(field.dataType));
  return JSON.stringify(value, null, 2);
}

const raw = computed({
  get: () => inputs.value[props.name] ?? defaultInput(),
  set: (value: string) => (inputs.value = { ...inputs.value, [props.name]: value }),
});

const parsed = computed<{ value: Record<string, any> | null; error: string }>(() => {
  try {
    const value = JSON.parse(raw.value);
    if (!value || typeof value !== 'object' || Array.isArray(value)) {
      return { value: null, error: t('workbench.inputObject') };
    }
    return { value, error: '' };
  } catch (error) {
    return { value: null, error: error instanceof Error ? error.message : String(error) };
  }
});

const simple = computed(() =>
  props.fields.filter((f) => ['number', 'string', 'boolean'].includes(f.dataType))
);
const showJson = computed(() => asJson.value || !simple.value.length || !parsed.value.value);

function read(path: string) {
  return path.split('.').reduce<any>((node, key) => node?.[key], parsed.value.value);
}

function setField(field: RunField, value: string | boolean) {
  const next = JSON.parse(JSON.stringify(parsed.value.value ?? {}));
  assign(next, field.name, field.dataType === 'number' && value !== '' ? Number(value) : value);
  raw.value = JSON.stringify(next, null, 2);
}

async function execute(ruleset: RuleSet, input: Record<string, any>) {
  const result = await executor.execute(ruleset, input, { mode: 'wasm', includeTrace: true });
  const path = result.trace?.path as string | string[] | undefined;
  return {
    result,
    outcome: {
      code: result.code,
      message: result.message,
      output: result.output,
      path: Array.isArray(path) ? path : (path ?? '').split(' -> ').filter((s) => s.trim()),
    } satisfies Outcome,
  };
}

let turn = 0;
async function run() {
  const input = parsed.value.value;
  if (!props.ruleset || !input || props.problem || props.busy) return;
  live.value = true;
  const id = ++turn;
  running.value = true;
  try {
    const current = await execute(props.ruleset, input);
    const baseline = props.published ? await execute(props.published, input) : null;
    if (id !== turn) return;
    outcome.value = current.outcome;
    online.value = baseline?.outcome ?? null;
    failure.value = '';
    emit('trace', {
      path: current.outcome.path,
      steps: (current.result.trace?.steps ?? []) as ExecutionTraceData['steps'],
      resultCode: current.outcome.code,
      resultMessage: current.outcome.message,
      output: current.outcome.output as Record<string, any>,
    });
  } catch (error) {
    if (id !== turn) return;
    outcome.value = null;
    online.value = null;
    failure.value = error instanceof Error ? error.message : String(error);
    emit('trace', null);
  } finally {
    if (id === turn) running.value = false;
  }
}

function reset() {
  turn++;
  live.value = false;
  running.value = false;
  outcome.value = null;
  online.value = null;
  failure.value = '';
  emit('trace', null);
}

// Another rule is another question: drop the answer to the previous one.
watch(() => props.name, reset);

let timer: ReturnType<typeof setTimeout> | undefined;
watch([() => JSON.stringify([props.ruleset, props.published]), raw, () => props.busy], () => {
  clearTimeout(timer);
  if (!live.value) return;
  if (parsed.value.error) {
    outcome.value = null;
    online.value = null;
    emit('trace', null);
    return;
  }
  timer = setTimeout(run, 220);
});
onBeforeUnmount(() => {
  clearTimeout(timer);
  reset();
});

const changed = computed(
  () =>
    !!online.value &&
    !!outcome.value &&
    JSON.stringify([online.value.code, online.value.output]) !==
      JSON.stringify([outcome.value.code, outcome.value.output])
);
const stepName = (id: string) => props.ruleset?.steps.find((s) => s.id === id)?.name || id;
const hasOutput = (value: unknown) =>
  !!value && typeof value === 'object' && Object.keys(value).length > 0;
</script>

<template>
  <aside class="dock" :aria-label="t('workbench.run')">
    <header class="dock__head">
      <strong>{{ t('workbench.run') }}</strong>
      <button class="dock__icon" :aria-label="t('common.close')" @click="emit('close')">
        <t-icon name="close" size="15px" />
      </button>
    </header>

    <div class="dock__body">
      <div class="dock__label">
        <span>{{ t('workbench.input') }}</span>
        <button v-if="simple.length" :aria-pressed="showJson" @click="asJson = !asJson">
          {{ showJson && parsed.value ? t('workbench.asFields') : 'JSON' }}
        </button>
      </div>
      <template v-if="showJson">
        <textarea
          v-model="raw"
          rows="9"
          spellcheck="false"
          :aria-label="t('workbench.input')"
          :aria-invalid="!!parsed.error"
        />
        <p v-if="parsed.error" class="dock__error">{{ parsed.error }}</p>
      </template>
      <div v-else class="dock__fields">
        <label v-for="field in simple" :key="field.name">
          <span :title="field.name">{{ field.name }}</span>
          <input
            v-if="field.dataType === 'boolean'"
            type="checkbox"
            :checked="!!read(field.name)"
            @change="setField(field, ($event.target as HTMLInputElement).checked)"
          />
          <input
            v-else
            :type="field.dataType === 'number' ? 'number' : 'text'"
            step="any"
            :value="read(field.name)"
            @input="setField(field, ($event.target as HTMLInputElement).value)"
            @keydown.enter="run"
          />
        </label>
      </div>

      <button
        class="dock__run"
        :disabled="running || busy || !!problem || !ruleset || !!parsed.error"
        @click="run"
      >
        <t-icon name="play" size="14px" />{{ t('workbench.runNow') }}
      </button>
      <p v-if="problem" class="dock__error">{{ problem }}</p>

      <section class="dock__result" aria-live="polite">
        <p v-if="failure" class="dock__error">{{ failure }}</p>
        <template v-else-if="outcome">
          <div v-if="online" class="dock__compare" :class="{ 'is-changed': changed }">
            {{ changed ? t('workbench.changed') : t('workbench.unchanged') }}
          </div>
          <div v-if="online && changed" class="dock__outcome is-online">
            <i18n-t keypath="workbench.online" tag="small" scope="global">
              <template #version
                ><code>{{ publishedVersion }}</code></template
              >
            </i18n-t>
            <b>{{ online.code }}</b>
            <span>{{ online.message }}</span>
          </div>
          <div class="dock__outcome">
            <small v-if="online">{{ t('workbench.draft') }}</small>
            <b>{{ outcome.code }}</b>
            <span>{{ outcome.message }}</span>
            <pre v-if="hasOutput(outcome.output)">{{
              JSON.stringify(outcome.output, null, 2)
            }}</pre>
          </div>

          <div class="dock__label">
            <span>{{ t('workbench.path') }}</span>
            <button @click="emit('show-flow')">{{ t('workbench.showFlow') }}</button>
          </div>
          <ol>
            <li v-for="(id, i) in outcome.path" :key="i">{{ stepName(id) }}</li>
          </ol>
          <button
            v-if="canSaveCase"
            class="dock__save"
            @click="emit('save-case', { input: parsed.value!, code: outcome.code })"
          >
            <t-icon name="task-checked" size="14px" />{{ t('workbench.saveCase') }}
          </button>
        </template>
      </section>
    </div>
  </aside>
</template>

<style scoped>
.dock {
  width: 330px;
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  min-height: 0;
  border-left: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-app);
  font-size: 13px;
}

.dock button {
  font-family: inherit;
  cursor: pointer;
}

.dock__head {
  height: 37px;
  flex-shrink: 0;
  padding: 0 8px 0 14px;
  display: flex;
  align-items: center;
  gap: 8px;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-toolbar);
}

.dock__icon {
  margin-left: auto;
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: var(--ordo-radius-md);
  background: none;
  color: var(--ordo-text-secondary);
}

.dock__icon:hover {
  background: var(--ordo-hover-bg);
}

.dock__body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 12px 14px 20px;
}

.dock__label {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 6px;
  font-weight: 600;
}

.dock__label button {
  border: 0;
  background: none;
  padding: 2px 0;
  font-size: 12px;
  color: var(--ordo-accent);
}

.dock__fields {
  display: grid;
  gap: 6px;
}

.dock__fields label {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 92px;
  align-items: center;
  gap: 8px;
}

.dock__fields span {
  font: 12px var(--ordo-font-mono);
  color: var(--ordo-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dock input:not([type='checkbox']),
.dock textarea {
  width: 100%;
  min-height: 30px;
  padding: 4px 8px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-input);
  color: var(--ordo-text-primary);
  font: 13px/1.5 var(--ordo-font-mono);
}

.dock input[type='checkbox'] {
  justify-self: start;
  width: 16px;
  height: 16px;
  accent-color: var(--ordo-accent);
}

.dock textarea {
  display: block;
  resize: vertical;
}

.dock :is(input, textarea, button):focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: 1px;
}

.dock__run,
.dock__save {
  width: 100%;
  min-height: 32px;
  margin-top: 10px;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  border: 1px solid var(--ordo-control-border);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
  font-size: 13px;
  font-weight: 600;
}

:is(.dock__run, .dock__save):hover:not(:disabled) {
  background: var(--ordo-bg-item-hover);
}

.dock__run:disabled {
  opacity: 0.55;
  cursor: default;
}

.dock__result {
  margin-top: 14px;
}

.dock__error {
  margin: 6px 0 0;
  color: var(--ordo-error);
  overflow-wrap: anywhere;
}

.dock__compare {
  margin-bottom: 8px;
  color: var(--ordo-text-secondary);
}

.dock__compare.is-changed {
  color: var(--ordo-warning);
  font-weight: 600;
}

.dock__outcome {
  display: grid;
  gap: 2px;
  margin-bottom: 10px;
  padding: 10px 12px;
  border: 1px solid var(--ordo-border-color);
  border-left: 3px solid var(--ordo-accent);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-panel);
}

.dock__outcome.is-online {
  border-left: 1px solid var(--ordo-border-color);
}

.dock__outcome small {
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.dock__outcome small code {
  font-family: var(--ordo-font-mono);
}

.dock__outcome b {
  font: 600 15px var(--ordo-font-mono);
}

.dock__outcome pre {
  margin: 6px 0 0;
  font: 12px/1.5 var(--ordo-font-mono);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

ol {
  margin: 0 0 4px;
  padding-left: 20px;
  line-height: 1.9;
}

@media (max-width: 1080px) {
  .dock {
    position: absolute;
    inset: 0 0 0 auto;
    width: min(360px, 100%);
    z-index: 30;
    box-shadow: var(--ordo-shadow-lg);
  }
}
</style>
