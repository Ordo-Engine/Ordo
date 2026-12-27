<script setup lang="ts">
import { computed, nextTick, ref } from 'vue';
import { OrdoStepEditor, useI18n } from '@ordo-engine/editor-vue';
import {
  StepGroup,
  generateId,
  validateRuleSet,
  type RuleSet,
  type Step,
} from '@ordo-engine/editor-core';
import {
  ArrowRight,
  ChevronDown,
  CircleStop,
  Diamond,
  Flag,
  FolderPlus,
  ListTree,
  Pencil,
  Plus,
  Square,
  Trash2,
  X,
  Check,
} from '@lucide/vue';
import { moveToGroup, newStep, outline, removeStep } from '../ruleOutline';
import { t } from '../locale';

const props = defineProps<{
  rules: RuleSet;
  suggestions: Array<{ path: string; label: string; type: string }>;
}>();
const emit = defineEmits<{ edit: [rule: RuleSet] }>();
const { t: label } = useI18n();
const selected = ref('');
const openGroup = ref('');
const collapsed = ref(new Set<string>());
const list = ref<HTMLElement>();
const groupList = computed(() => props.rules.groups ?? []);
const validation = computed(() => validateRuleSet(props.rules));
const sections = computed(() => {
  const rows = outline(props.rules, t);
  const organized = new Set<string>();
  const groups = groupList.value.map((group) => {
    const items = rows.filter(
      ({ step }) => group.stepIds.includes(step.id) && !organized.has(step.id)
    );
    for (const { step } of items) organized.add(step.id);
    return { group, items };
  });
  const remaining = rows.filter(({ step }) => !organized.has(step.id));
  return [...groups, ...(remaining.length ? [{ group: null, items: remaining }] : [])];
});
const types = {
  decision: { icon: Diamond, label: 'step.decision' },
  action: { icon: Square, label: 'step.action' },
  terminal: { icon: CircleStop, label: 'step.terminal' },
  sub_rule: { icon: ListTree, label: 'step.subRule' },
};
function set(changes: Partial<RuleSet>) {
  emit('edit', { ...props.rules, ...changes });
}
function text(event: Event) {
  return (event.target as HTMLInputElement).value;
}
async function reveal(id: string) {
  selected.value = selected.value === id ? '' : id;
  if (!selected.value) return;
  await nextTick();
  const row = list.value?.querySelector<HTMLElement>('.chosen');
  if (row && list.value) {
    list.value.scrollTop +=
      row.getBoundingClientRect().top - list.value.getBoundingClientRect().top;
  }
}
async function createGroup() {
  const group = StepGroup.create({
    id: generateId('group'),
    name: label('flow.group') + ' ' + (groupList.value.length + 1),
    color: '#4765b8',
  });
  set({ groups: [...groupList.value, group] });
  openGroup.value = group.id;
  await nextTick();
  const field = list.value?.querySelector<HTMLInputElement>('.group-fields input');
  field?.focus();
  field?.select();
}
function patchGroup(id: string, update: Partial<StepGroup>) {
  set({ groups: groupList.value.map((g) => (g.id === id ? { ...g, ...update } : g)) });
}
function add(kind: Step['type'], destination?: string) {
  const step = newStep(props.rules, kind, label(types[kind].label));
  const changes: Partial<RuleSet> = {
    steps: [...props.rules.steps, step],
    startStepId: props.rules.startStepId || step.id,
  };
  if (destination) {
    changes.groups = moveToGroup(groupList.value, step.id, destination);
    collapsed.value.delete(destination);
  }
  set(changes);
  void reveal(step.id);
}
function updateStep(step: Step) {
  set({ steps: props.rules.steps.map((s) => (s.id === step.id ? step : s)) });
}
function remove(id: string) {
  selected.value = '';
  emit('edit', removeStep(props.rules, id));
}
function move(id: string, destination: string) {
  collapsed.value.delete(destination);
  set({ groups: moveToGroup(groupList.value, id, destination) });
}
function closeMenu(e: Event) {
  (e.currentTarget as HTMLElement).closest('details')?.removeAttribute('open');
}
function blurMenu(e: FocusEvent) {
  const menu = e.currentTarget as HTMLDetailsElement;
  if (!menu.contains(e.relatedTarget as Node)) menu.open = false;
}
</script>

<template>
  <div class="outline-form">
    <header class="outline-bar">
      <label class="name-field"
        ><span>{{ t('规则名', 'Rule name', '規則名稱') }}</span>
        <input
          :value="rules.config.name"
          @input="set({ config: { ...rules.config, name: text($event) } })"
        />
      </label>
      <div class="manage">
        <button class="group-new" @click="createGroup">
          <FolderPlus />{{ label('flow.createGroup') }}
        </button>
        <details class="add-menu" @focusout="blurMenu" @keydown.esc="closeMenu">
          <summary><Plus />{{ t('添加步骤', 'Add step', '新增步驟') }}<ChevronDown /></summary>
          <div>
            <button
              v-for="(item, key) in types"
              :key="key"
              @click="
                add(key);
                closeMenu($event);
              "
            >
              <component :is="item.icon" />{{ label(item.label) }}
            </button>
          </div>
        </details>
      </div>
    </header>
    <div class="legend">
      <span>{{ t('步骤', 'Step', '步驟') }} · {{ rules.steps.length }}</span
      ><span>{{ t('条件或结果码', 'Condition or result code', '條件或結果碼') }}</span
      ><span>{{ t('去向或输出', 'Next step or output', '去向或輸出') }}</span>
    </div>
    <div class="rule-list" ref="list">
      <p v-if="!rules.steps.length" class="vacant">
        {{
          t(
            '添加第一个步骤后，它会成为起点。',
            'The first step you add becomes the start.',
            '新增的第一個步驟將成為起點。'
          )
        }}
      </p>
      <section
        v-for="section in sections"
        :key="section.group?.id ?? 'ungrouped'"
        class="rule-section"
      >
        <div v-if="section.group" class="group-bar">
          <button
            class="group-title"
            :aria-expanded="!collapsed.has(section.group.id)"
            @click="
              collapsed.has(section.group.id)
                ? collapsed.delete(section.group.id)
                : collapsed.add(section.group.id)
            "
          >
            <ChevronDown />{{ section.group.name }} <small>{{ section.items.length }}</small>
          </button>
          <details class="add-menu" @focusout="blurMenu" @keydown.esc="closeMenu">
            <summary :aria-label="t('添加到分组', 'Add to group', '新增至群組')"><Plus /></summary>
            <div>
              <button
                v-for="(item, key) in types"
                :key="key"
                @click="
                  add(key, section.group.id);
                  closeMenu($event);
                "
              >
                <component :is="item.icon" />{{ label(item.label) }}
              </button>
            </div>
          </details>
          <button
            :aria-label="t('编辑分组', 'Edit group', '編輯群組')"
            @click="openGroup = openGroup === section.group.id ? '' : section.group.id"
          >
            <Pencil />
          </button>
        </div>
        <div v-else-if="groupList.length" class="group-bar">
          {{ t('未分组', 'Ungrouped', '未分組') }}
        </div>
        <div v-if="section.group && openGroup === section.group.id" class="group-fields">
          <input
            :aria-label="t('分组名称', 'Group name', '群組名稱')"
            :value="section.group.name"
            @input="patchGroup(section.group.id, { name: text($event) })"
          />
          <input
            :placeholder="label('common.description')"
            :value="section.group.description"
            @input="patchGroup(section.group.id, { description: text($event) })"
          />
          <button
            class="remove"
            @click="set({ groups: groupList.filter((g) => g.id !== section.group?.id) })"
          >
            <Trash2 />{{ t('解散分组', 'Ungroup', '解散群組') }}
          </button>
          <button @click="openGroup = ''" :aria-label="label('common.confirm')"><Check /></button>
        </div>
        <template v-if="!section.group || !collapsed.has(section.group.id)">
          <article
            v-for="{ step, paths } in section.items"
            :key="step.id"
            class="outline-row"
            :data-step="step.id"
            :class="{ chosen: selected === step.id }"
          >
            <button class="overview" :aria-expanded="selected === step.id" @click="reveal(step.id)">
              <span class="step-title">
                <component
                  :is="types[step.type].icon"
                  :class="step.type"
                  :aria-label="label(types[step.type].label)"
                />
                <b>{{ step.name || step.id }}</b>
                <small class="start" v-if="rules.startStepId === step.id">{{
                  t('起点', 'Start', '起點')
                }}</small>
              </span>
              <span class="routes">
                <span v-for="(path, i) in paths" :key="i" class="route">
                  <code :class="{ otherwise: path.otherwise, code: step.type === 'terminal' }">{{
                    path.label
                  }}</code>
                  <span :class="{ missing: path.missing, outputs: step.type === 'terminal' }"
                    ><ArrowRight v-if="step.type !== 'terminal'" />{{ path.next }}</span
                  >
                </span>
              </span>
              <ChevronDown class="fold" />
            </button>
            <div v-if="selected === step.id" class="step-detail">
              <div class="edit-tools">
                <select
                  v-if="groupList.length"
                  :aria-label="t('移动到分组', 'Move to group', '移動至群組')"
                  :value="section.group?.id ?? ''"
                  @change="move(step.id, text($event))"
                >
                  <option value="">{{ t('未分组', 'Ungrouped', '未分組') }}</option>
                  <option v-for="g in groupList" :key="g.id" :value="g.id">{{ g.name }}</option>
                </select>
                <button v-if="rules.startStepId !== step.id" @click="set({ startStepId: step.id })">
                  <Flag />{{ t('设为起点', 'Set start', '設為起點') }}
                </button>
                <button class="remove" @click="remove(step.id)">
                  <Trash2 />{{ label('common.deleteStep') }}
                </button>
                <button class="done" @click="reveal(step.id)">
                  <X />{{ t('收起', 'Close', '收合') }}
                </button>
              </div>
              <OrdoStepEditor
                :model-value="step"
                :available-steps="rules.steps"
                :available-sub-rules="rules.subRules"
                :show-delete="false"
                :suggestions="suggestions"
                @update:model-value="updateStep"
              />
            </div>
          </article>
        </template>
      </section>
    </div>
    <details class="issues" v-if="rules.steps.length && !validation.valid">
      <summary>
        {{ validation.errors.length }} {{ t('处待检查', 'issues to review', '處待檢查') }}
      </summary>
      <p v-for="(issue, i) in validation.errors" :key="i">{{ issue.message }}</p>
    </details>
  </div>
</template>
<style src="../styles/outline.css"></style>
