<script setup lang="ts">
/**
 * RuleOutline — the rule as an ordered, readable list of conditions and routes.
 * The full step editor is mounted only for the row being edited.
 * Same reading order as the Playground's rule form.
 */
import { computed, nextTick, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import {
  Step,
  StepGroup,
  conditionToString,
  exprToString,
  generateId,
  validateRuleSet,
  type RuleSet,
} from '@ordo-engine/editor-core';
import {
  OrdoIcon,
  OrdoStepEditor,
  type FieldSuggestion,
  type SubRuleAssetOption,
} from '@ordo-engine/editor-vue';

const props = defineProps<{
  modelValue: RuleSet;
  disabled?: boolean;
  suggestions?: FieldSuggestion[];
  managedSubRules?: SubRuleAssetOption[];
  /** Steps hit by the last run, in order. */
  path?: string[];
}>();
const emit = defineEmits<{
  'update:modelValue': [rule: RuleSet];
  'open-sub-rule': [name: string];
}>();
const { t } = useI18n();

const KINDS = ['decision', 'action', 'terminal', 'sub_rule'] as const;

const selected = ref('');
const editingGroup = ref('');
const collapsed = ref(new Set<string>());
const list = ref<HTMLElement>();
const groups = computed(() => props.modelValue.groups ?? []);
const issues = computed(() =>
  props.modelValue.steps.length ? validateRuleSet(props.modelValue).errors : []
);

interface Route {
  label: string;
  next: string;
  otherwise?: boolean;
  missing?: boolean;
}

const rows = computed(() => {
  const names = new Map(props.modelValue.steps.map((s) => [s.id, s.name || s.id]));
  const target = (id: string) =>
    names.get(id) ?? (id ? t('workbench.missingStep') : t('workbench.unconnected'));
  return props.modelValue.steps.map((step) => {
    const routes: Route[] = [];
    if (step.type === 'decision') {
      for (const branch of step.branches) {
        routes.push({
          label: conditionToString(branch.condition),
          next: target(branch.nextStepId),
          missing: !names.has(branch.nextStepId),
        });
      }
      routes.push({
        label: t('workbench.otherwise'),
        next: target(step.defaultNextStepId),
        otherwise: true,
        missing: !names.has(step.defaultNextStepId),
      });
    } else if (step.type === 'action') {
      routes.push({
        label:
          step.assignments?.map((a) => `${a.name} = ${exprToString(a.value)}`).join(', ') ||
          t('workbench.type.action'),
        next: target(step.nextStepId),
        missing: !names.has(step.nextStepId),
      });
    } else if (step.type === 'sub_rule') {
      routes.push({
        label: step.refName,
        next: step.nextStepId ? target(step.nextStepId) : t('workbench.returns'),
      });
    } else {
      routes.push({
        label: step.code,
        next: step.output?.map((o) => o.name).join(', ') || t('workbench.ends'),
      });
    }
    return { step, routes };
  });
});

const sections = computed(() => {
  const placed = new Set<string>();
  const named = groups.value.map((group) => {
    const items = rows.value.filter(
      ({ step }) => group.stepIds.includes(step.id) && !placed.has(step.id)
    );
    for (const { step } of items) placed.add(step.id);
    return { group: group as StepGroup | null, items };
  });
  const rest = rows.value.filter(({ step }) => !placed.has(step.id));
  return rest.length ? [...named, { group: null, items: rest }] : named;
});

watch(
  () => props.modelValue.config.name,
  () => {
    selected.value = '';
    editingGroup.value = '';
  }
);

const value = (event: Event) => (event.target as HTMLInputElement).value;

function patch(changes: Partial<RuleSet>) {
  emit('update:modelValue', { ...props.modelValue, ...changes });
}

async function toggle(id: string) {
  selected.value = selected.value === id ? '' : id;
  await nextTick();
  if (selected.value) {
    list.value?.querySelector('.row.is-open')?.scrollIntoView({ block: 'nearest' });
  }
}

function place(stepId: string, destination?: string) {
  return groups.value.map((group) => {
    const ids = group.stepIds.filter((id) => id !== stepId);
    return { ...group, stepIds: group.id === destination ? [...ids, stepId] : ids };
  });
}

function addStep(kind: Step['type'], destination?: string) {
  const id = generateId('step');
  const name = t(`workbench.type.${kind}`);
  const step: Step =
    kind === 'decision'
      ? Step.decision({ id, name, branches: [], defaultNextStepId: '' })
      : kind === 'action'
        ? Step.action({ id, name, nextStepId: '' })
        : kind === 'terminal'
          ? Step.terminal({ id, name, code: 'RESULT' })
          : Step.subRule({ id, name, refName: '', nextStepId: '' });
  patch({
    steps: [...props.modelValue.steps, step],
    startStepId: props.modelValue.startStepId || id,
    ...(destination ? { groups: place(id, destination) } : {}),
  });
  if (destination) collapsed.value.delete(destination);
  void toggle(id);
}

function updateStep(step: Step) {
  patch({ steps: props.modelValue.steps.map((s) => (s.id === step.id ? step : s)) });
}

function removeStep(id: string) {
  const detach = (next: string) => (next === id ? '' : next);
  selected.value = '';
  patch({
    startStepId: detach(props.modelValue.startStepId),
    groups: place(id),
    steps: props.modelValue.steps
      .filter((s) => s.id !== id)
      .map((s): Step => {
        if (s.type === 'terminal') return s;
        if (s.type === 'decision') {
          return {
            ...s,
            branches: s.branches.map((b) => ({ ...b, nextStepId: detach(b.nextStepId) })),
            defaultNextStepId: detach(s.defaultNextStepId),
          };
        }
        return { ...s, nextStepId: detach(s.nextStepId) };
      }),
  });
}

function addGroup() {
  const group = StepGroup.create({
    id: generateId('group'),
    name: `${t('workbench.group')} ${groups.value.length + 1}`,
    color: '#4765b8',
  });
  patch({ groups: [...groups.value, group] });
  editingGroup.value = group.id;
}

function patchGroup(id: string, changes: Partial<StepGroup>) {
  patch({ groups: groups.value.map((g) => (g.id === id ? { ...g, ...changes } : g)) });
}

const addOptions = computed(() =>
  KINDS.map((kind) => ({ content: t(`workbench.type.${kind}`), value: kind }))
);
const hitOrder = (id: string) => (props.path?.indexOf(id) ?? -1) + 1;
</script>

<template>
  <div class="outline">
    <div class="outline__head">
      <span>{{ t('workbench.steps', { n: modelValue.steps.length }) }}</span>
      <span>{{ t('workbench.conditionOrCode') }}</span>
      <span>{{ t('workbench.nextOrOutput') }}</span>
      <div v-if="!disabled" class="outline__tools">
        <button @click="addGroup">{{ t('workbench.newGroup') }}</button>
        <t-dropdown trigger="click" :options="addOptions" @click="(o: any) => addStep(o.value)">
          <button><t-icon name="add" size="14px" />{{ t('workbench.addStep') }}</button>
        </t-dropdown>
      </div>
    </div>

    <div ref="list" class="outline__list">
      <p v-if="!modelValue.steps.length" class="outline__empty">{{ t('workbench.noSteps') }}</p>
      <section v-for="section in sections" :key="section.group?.id ?? 'rest'">
        <div v-if="section.group" class="group">
          <button
            class="group__title"
            :aria-expanded="!collapsed.has(section.group.id)"
            @click="
              collapsed.has(section.group.id)
                ? collapsed.delete(section.group.id)
                : collapsed.add(section.group.id)
            "
          >
            <t-icon
              :name="collapsed.has(section.group.id) ? 'chevron-right' : 'chevron-down'"
              size="14px"
            />
            {{ section.group.name }} <small>{{ section.items.length }}</small>
          </button>
          <template v-if="!disabled">
            <t-dropdown
              trigger="click"
              :options="addOptions"
              @click="(o: any) => addStep(o.value, section.group!.id)"
            >
              <button class="icon" :aria-label="t('workbench.addStep')">
                <t-icon name="add" size="14px" />
              </button>
            </t-dropdown>
            <button
              class="icon"
              :aria-label="t('workbench.editGroup')"
              @click="editingGroup = editingGroup === section.group.id ? '' : section.group.id"
            >
              <t-icon name="edit" size="14px" />
            </button>
          </template>
        </div>
        <div v-else-if="groups.length" class="group">{{ t('workbench.ungrouped') }}</div>
        <div v-if="section.group && editingGroup === section.group.id" class="group__form">
          <input
            :value="section.group.name"
            :aria-label="t('common.name')"
            @input="patchGroup(section.group.id, { name: value($event) })"
          />
          <input
            :value="section.group.description"
            :placeholder="t('common.description')"
            @input="patchGroup(section.group.id, { description: value($event) })"
          />
          <button
            class="is-danger"
            @click="patch({ groups: groups.filter((g) => g.id !== section.group?.id) })"
          >
            {{ t('workbench.ungroup') }}
          </button>
          <button @click="editingGroup = ''">{{ t('workbench.done') }}</button>
        </div>

        <template v-if="!section.group || !collapsed.has(section.group.id)">
          <article
            v-for="{ step, routes } in section.items"
            :key="step.id"
            class="row"
            :class="{ 'is-open': selected === step.id, 'is-hit': hitOrder(step.id) > 0 }"
            :data-step="step.id"
          >
            <button
              class="row__main"
              :aria-expanded="selected === step.id"
              @click="toggle(step.id)"
            >
              <span class="row__name">
                <i v-if="hitOrder(step.id)" class="row__hit">{{ hitOrder(step.id) }}</i>
                <OrdoIcon v-else :name="step.type" :size="14" />
                <b>{{ step.name || step.id }}</b>
                <small v-if="modelValue.startStepId === step.id">{{ t('workbench.start') }}</small>
              </span>
              <template v-for="(route, i) in routes" :key="i">
                <code :class="{ 'is-otherwise': route.otherwise }">{{ route.label }}</code>
                <span
                  class="row__next"
                  :class="{ 'is-missing': route.missing, 'is-output': step.type === 'terminal' }"
                  ><template v-if="step.type !== 'terminal'">→ </template>{{ route.next }}</span
                >
              </template>
            </button>

            <div v-if="selected === step.id" class="row__edit">
              <div v-if="!disabled" class="row__tools">
                <select
                  v-if="groups.length"
                  :value="section.group?.id ?? ''"
                  :aria-label="t('workbench.moveTo')"
                  @change="patch({ groups: place(step.id, value($event)) })"
                >
                  <option value="">{{ t('workbench.ungrouped') }}</option>
                  <option v-for="g in groups" :key="g.id" :value="g.id">{{ g.name }}</option>
                </select>
                <button
                  v-if="modelValue.startStepId !== step.id"
                  @click="patch({ startStepId: step.id })"
                >
                  {{ t('workbench.setStart') }}
                </button>
                <button class="is-danger" @click="removeStep(step.id)">
                  {{ t('workbench.deleteStep') }}
                </button>
              </div>
              <OrdoStepEditor
                :model-value="step"
                :available-steps="modelValue.steps"
                :available-sub-rules="modelValue.subRules ?? {}"
                :managed-sub-rules="managedSubRules"
                :suggestions="suggestions"
                :disabled="disabled"
                :show-delete="false"
                @update:model-value="updateStep"
                @open-sub-rule="(name: string) => emit('open-sub-rule', name)"
              />
            </div>
          </article>
        </template>
      </section>
    </div>

    <details v-if="issues.length" class="outline__issues">
      <summary>{{ t('workbench.issues', { n: issues.length }) }}</summary>
      <p v-for="(issue, i) in issues" :key="i">{{ issue.message }}</p>
    </details>
  </div>
</template>

<style scoped>
.outline {
  flex: 1;
  min-height: 0;
  height: 100%;
  display: flex;
  flex-direction: column;
  container-type: inline-size;
  background: var(--ordo-bg-app);
  font-size: 13px;
  --columns: minmax(150px, 27%) minmax(150px, 36%) minmax(0, 1fr);
}

.outline button {
  font-family: inherit;
  cursor: pointer;
}

.outline :is(button, input, select, summary):focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.outline__head {
  position: relative;
  min-height: 36px;
  flex-shrink: 0;
  padding: 0 16px;
  display: grid;
  grid-template-columns: var(--columns);
  align-items: center;
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-toolbar);
  color: var(--ordo-text-secondary);
  font-size: 12px;
}

.outline__tools {
  position: absolute;
  right: 12px;
  display: flex;
  gap: 6px;
}

:is(.outline__tools, .row__tools, .group__form) button {
  height: 28px;
  padding: 0 10px;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: 1px solid transparent;
  border-radius: var(--ordo-radius-md);
  background: none;
  font-size: 13px;
  color: var(--ordo-text-secondary);
  white-space: nowrap;
}

:is(.outline__tools, .row__tools, .group__form) button:hover {
  background: var(--ordo-hover-bg);
}

.outline__tools button {
  height: 26px;
  border-color: var(--ordo-border-color);
  background: var(--ordo-bg-panel);
  color: var(--ordo-text-primary);
  font-size: 12px;
  font-weight: 500;
}

.outline__tools button:hover {
  background: var(--ordo-bg-item-hover);
}

.outline button.is-danger {
  color: var(--ordo-error);
}

.outline__list {
  flex: 1;
  min-height: 0;
  overflow: auto;
}

.outline__empty {
  padding: 48px 16px;
  text-align: center;
  color: var(--ordo-text-secondary);
}

.group {
  min-height: 34px;
  padding: 0 12px 0 16px;
  display: flex;
  align-items: center;
  gap: 2px;
  background: var(--ordo-gray-100);
  border-bottom: 1px solid var(--ordo-border-light);
  font-weight: 600;
}

.group__title {
  margin-right: auto;
  padding: 6px 8px 6px 0;
  display: flex;
  align-items: center;
  gap: 6px;
  border: 0;
  background: none;
  font-size: 13px;
  font-weight: 600;
  color: var(--ordo-text-primary);
}

.group small {
  font-weight: 400;
  color: var(--ordo-text-secondary);
}

.icon {
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: var(--ordo-radius-md);
  background: none;
  color: var(--ordo-text-secondary);
}

.icon:hover {
  background: var(--ordo-hover-bg);
}

.group__form,
.row__tools {
  padding: 8px 16px;
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.group__form input,
.row__tools select {
  min-width: 120px;
  height: 30px;
  padding: 0 8px;
  border: 1px solid var(--ordo-border-color);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-input);
  color: var(--ordo-text-primary);
  font: inherit;
}

.group__form input {
  flex: 1;
}

.row {
  border-bottom: 1px solid var(--ordo-border-color);
  background: var(--ordo-bg-panel);
}

.row__main {
  width: 100%;
  min-height: 34px;
  padding: 6px 16px;
  display: grid;
  grid-template-columns: var(--columns);
  align-items: start;
  row-gap: 3px;
  border: 0;
  background: none;
  text-align: left;
  font-size: 13px;
  line-height: 20px;
  color: var(--ordo-text-primary);
}

.row__main:hover {
  background: var(--ordo-bg-item-hover);
}

.is-open > .row__main {
  background: var(--ordo-bg-row-open);
}

.row__name {
  grid-column: 1;
  padding-right: 12px;
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.row__name b {
  font-weight: 600;
  overflow-wrap: anywhere;
}

.row__name :deep(svg) {
  flex-shrink: 0;
  color: var(--ordo-text-secondary);
}

.row__name small {
  flex-shrink: 0;
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.row__hit {
  width: 18px;
  height: 18px;
  margin: 0 -2px;
  flex-shrink: 0;
  border-radius: 50%;
  background: var(--ordo-success);
  color: var(--ordo-text-inverse);
  font: 600 11px/18px var(--ordo-font-sans);
  text-align: center;
}

.row__main code {
  grid-column: 2;
  padding-right: 12px;
  font: 12px/20px var(--ordo-font-mono);
  overflow-wrap: anywhere;
}

.row__main code.is-otherwise {
  font: inherit;
  color: var(--ordo-text-secondary);
}

.row__next {
  grid-column: 3;
  overflow-wrap: anywhere;
}

.row__next.is-output {
  font: 12px/20px var(--ordo-font-mono);
  color: var(--ordo-text-secondary);
}

.row__next.is-missing {
  color: var(--ordo-error);
}

.row__tools {
  justify-content: flex-end;
  padding: 0 0 4px;
}

.row__tools select {
  margin-right: auto;
}

.row__edit {
  padding: 8px 16px 16px;
  border-top: 1px solid var(--ordo-border-light);
}

.outline__issues {
  flex-shrink: 0;
  max-height: 140px;
  overflow: auto;
  padding: 8px 16px;
  border-top: 1px solid var(--ordo-border-color);
  color: var(--ordo-error);
}

.outline__issues p {
  margin: 4px 0;
}

@container (max-width: 620px) {
  .outline__head {
    display: flex;
    justify-content: space-between;
  }

  .outline__head > span:not(:first-child) {
    display: none;
  }

  .outline__tools {
    position: static;
  }

  .row__main {
    grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr);
  }

  .row__name {
    grid-column: 1 / -1;
  }

  .row__main code {
    grid-column: 1;
  }

  .row__next {
    grid-column: 2;
  }

  .row__edit {
    padding-inline: 10px;
  }
}
</style>
