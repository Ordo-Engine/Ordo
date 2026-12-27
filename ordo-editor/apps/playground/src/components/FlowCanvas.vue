<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useVueFlow } from '@vue-flow/core';
import { OrdoFlowEditor, useI18n } from '@ordo-engine/editor-vue';
import type { RuleSet, Step } from '@ordo-engine/editor-core';
import {
  Map as MapIcon,
  Maximize2,
  Plus,
  Minus,
  Lock,
  LockOpen,
  ChevronDown,
  LayoutGrid,
  Trash2,
  Diamond,
  Circle,
  Square,
  Layers,
  FolderPlus,
  Spline,
  Waypoints,
} from '@lucide/vue';
import { t, lang } from '../locale';
import type { overlay } from '../decision';

type Preferences = { direction: 'LR' | 'RL' | 'TB' | 'BT'; style: 'bezier' | 'step' };
const props = defineProps<{
  rules: RuleSet;
  table: boolean;
  trace: ReturnType<typeof overlay>;
  suggestions: Array<{ path: string; label: string; type: string }>;
  preferences?: Preferences;
}>();
const emit = defineEmits<{ edit: [rules: RuleSet]; layout: [preferences: Preferences] }>();
const { fitView, zoomIn, zoomOut, setInteractive, nodesDraggable } = useVueFlow();
const portrait = window.matchMedia('(max-width:600px)').matches;
const { t: label } = useI18n();
const focus = ref('');
const minimap = ref(false);
const addMenu = ref<HTMLDetailsElement>();
// A compiled table is not editable. Its preview can still change direction
// without recompiling it (the compiler gives each branch a fresh ID).
const model = computed(() => {
  if (!props.table) {
    if (
      !portrait ||
      props.rules.config.metadata?._flowLayoutDirection ||
      props.rules.steps.some((s) => !!s.position)
    )
      return props.rules;
    return {
      ...props.rules,
      config: {
        ...props.rules.config,
        metadata: { ...props.rules.config.metadata, _flowLayoutDirection: 'TB' },
      },
    };
  }
  return {
    ...props.rules,
    config: {
      ...props.rules.config,
      metadata: {
        ...props.rules.config.metadata,
        _flowLayoutDirection: props.preferences?.direction ?? (portrait ? 'TB' : 'LR'),
        _flowEdgeStyle: props.preferences?.style ?? 'bezier',
      },
    },
    steps: props.rules.steps.map((s) => ({ ...s, position: undefined })),
  };
});
const kinds = [
  { id: 'decision', icon: Diamond, key: 'step.decision' },
  { id: 'action', icon: Square, key: 'step.action' },
  { id: 'terminal', icon: Circle, key: 'step.terminal' },
  { id: 'sub_rule', icon: Layers, key: 'step.subRule' },
] as const;
function startDrag(event: DragEvent, kind: Step['type']) {
  if (!event.dataTransfer) return;
  event.dataTransfer.effectAllowed = 'copy';
  event.dataTransfer.setData('application/x-ordo-flow-node', kind);
  event.dataTransfer.setData('text/plain', kind);
}
function closeMenu() {
  if (addMenu.value) addMenu.value.open = false;
}
function navigate(id: string) {
  focus.value = id;
  void fitView({ nodes: id ? [id] : undefined, padding: 0.12, maxZoom: id ? 1.35 : 1.15 });
}
function saveLayout(preferences: Preferences) {
  focus.value = '';
  if (props.table) emit('layout', preferences);
}
watch(
  () => props.trace,
  () => (focus.value = '')
);
</script>
<template>
  <OrdoFlowEditor
    :class="{ 'show-minimap': minimap }"
    :model-value="model"
    :locale="lang"
    :suggestions="suggestions"
    :disabled="table"
    :execution-trace="trace"
    @update:model-value="emit('edit', $event)"
    @layout-change="saveLayout"
  >
    <template #toolbar="tools">
      <div class="canvas-controls" @keydown.esc="closeMenu">
        <details
          ref="addMenu"
          class="insert"
          v-if="!table"
          @focusout="!addMenu?.contains($event.relatedTarget as Node) && closeMenu()"
        >
          <summary><Plus />{{ t('添加', 'Add', '新增') }}<ChevronDown /></summary>
          <div class="menu">
            <button
              v-for="kind in kinds"
              :key="kind.id"
              draggable="true"
              @dragstart="
                startDrag($event, kind.id);
                tools.startDrag(kind.id);
              "
              @dragend="
                tools.endDrag();
                closeMenu();
              "
              @click="
                tools.add(kind.id);
                closeMenu();
              "
            >
              <component :is="kind.icon" />{{ label(kind.key) }}
            </button>
            <button
              @click="
                tools.group();
                closeMenu();
              "
            >
              <FolderPlus />{{ label('flow.group') }}
            </button>
          </div>
        </details>
        <select
          class="toolbar-select"
          :aria-label="label('flow.direction')"
          :title="label('flow.direction')"
          :value="tools.direction"
          @change="
            tools.setDirection(
              ($event.target as HTMLSelectElement).value as Preferences['direction']
            )
          "
        >
          <option value="LR">{{ label('flow.lr') }}</option>
          <option value="RL">{{ label('flow.rl') }}</option>
          <option value="TB">{{ label('flow.tb') }}</option>
          <option value="BT">{{ label('flow.bt') }}</option>
        </select>
        <button
          class="auto"
          @click="
            focus = '';
            tools.layout();
          "
          :aria-label="t('自动布局', 'Auto layout', '自動排版')"
          :title="t('自动布局', 'Auto layout', '自動排版')"
        >
          <LayoutGrid /><span>{{ t('自动布局', 'Auto layout', '自動排版') }}</span>
        </button>
        <div class="edges">
          <button
            v-for="option in ['bezier', 'step'] as const"
            :key="option"
            :aria-pressed="tools.edgeStyle === option"
            :title="
              option === 'bezier' ? t('贝塞尔', 'Bézier', '貝茲曲線') : t('阶梯', 'Step', '階梯')
            "
            :aria-label="
              option === 'bezier' ? t('贝塞尔', 'Bézier', '貝茲曲線') : t('阶梯', 'Step', '階梯')
            "
            @click="tools.setStyle(option)"
          >
            <Spline v-if="option === 'bezier'" /><Waypoints v-else /><span>{{
              option === 'bezier' ? t('贝塞尔', 'Bézier', '貝茲曲線') : t('阶梯', 'Step', '階梯')
            }}</span>
          </button>
        </div>
        <button
          v-if="!table"
          class="remove"
          :disabled="!tools.hasSelection"
          :title="label('common.delete')"
          :aria-label="label('common.delete')"
          @click="tools.remove()"
        >
          <Trash2 />
        </button>
        <select
          class="focus-step"
          :aria-label="t('定位到步骤', 'Focus a step', '定位至步驟')"
          :value="focus"
          @change="navigate(($event.target as HTMLSelectElement).value)"
        >
          <option value="">{{ t('定位到步骤', 'Focus a step', '定位至步驟') }}</option>
          <option v-for="step in rules.steps" :key="step.id" :value="step.id">
            {{ step.name }}
          </option>
        </select>
        <button class="mobile-zoom" :aria-label="t('放大', 'Zoom in', '放大')" @click="zoomIn()">
          <Plus />
        </button>
        <button class="mobile-zoom" :aria-label="t('缩小', 'Zoom out', '縮小')" @click="zoomOut()">
          <Minus />
        </button>
        <button
          class="mobile-zoom"
          v-if="!table"
          :aria-pressed="!nodesDraggable"
          :aria-label="t('锁定画布', 'Lock canvas', '鎖定畫布')"
          @click="setInteractive(!nodesDraggable)"
        >
          <LockOpen v-if="nodesDraggable" /><Lock v-else />
        </button>
        <button
          class="fit"
          @click="navigate('')"
          :title="t('全图', 'Fit all', '全圖')"
          :aria-label="t('全图', 'Fit all', '全圖')"
        >
          <Maximize2 /><span>{{ t('全图', 'Fit all', '全圖') }}</span>
        </button>
        <button
          class="map-toggle"
          :title="t('缩略图', 'Minimap', '縮圖')"
          :aria-label="t('缩略图', 'Minimap', '縮圖')"
          :aria-pressed="minimap"
          @click="minimap = !minimap"
        >
          <MapIcon />
        </button>
      </div>
    </template>
  </OrdoFlowEditor>
  <div v-if="trace" class="path-summary">
    <b>{{ trace.resultCode }}</b
    ><span>{{ trace.steps.map((s) => s.name).join(' → ') }}</span>
  </div>
</template>
<style scoped>
.canvas-controls,
.canvas-controls button,
.canvas-controls summary,
.path-summary,
.edges {
  display: flex;
  align-items: center;
  gap: 7px;
}
.canvas-controls {
  padding: 10px 12px;
  border-bottom: 1px solid var(--line);
  background: var(--paper);
  position: relative;
  flex-wrap: wrap;
  z-index: 8;
  container-type: inline-size;
}
.canvas-controls button,
.canvas-controls summary,
.canvas-controls select {
  border: 1px solid transparent;
  border-radius: 6px;
  min-height: 35px;
  justify-content: center;
  background: var(--paper);
  padding: 0 10px;
  font-size: 14px;
  font-weight: 550;
  white-space: nowrap;
  color: var(--ink);
}
.canvas-controls summary {
  list-style: none;
  cursor: pointer;
  color: var(--brand);
  background: var(--wash);
}
.canvas-controls summary::-webkit-details-marker {
  display: none;
}
.canvas-controls select {
  border-color: var(--line);
  max-width: 188px;
}
.canvas-controls button:hover:not(:disabled),
.canvas-controls summary:hover {
  background: var(--tint);
  color: var(--brand);
}
.canvas-controls button[aria-pressed='true'] {
  color: var(--brand);
  background: var(--wash);
}
.edges {
  gap: 1px;
  padding-inline: 6px;
}
.focus-step {
  margin-left: auto;
}
.insert {
  position: relative;
}
.menu {
  position: absolute;
  top: calc(100% + 5px);
  left: 0;
  background: var(--paper);
  box-shadow: 0 6px 22px #182d551a;
  border: 1px solid var(--line);
  border-radius: 10px;
  min-width: 172px;
  padding: 6px;
}
.menu button {
  width: 100%;
  justify-content: flex-start;
  gap: 10px;
  padding: 0 12px;
  min-height: 40px;
}
.remove:hover {
  color: var(--bad) !important;
}
.path-summary {
  font-size: 13px;
  border-top: 1px solid var(--line);
  gap: 14px;
  padding: 10px 18px;
  color: var(--muted);
}
.path-summary b {
  color: var(--ink);
}
.path-summary span {
  overflow-x: auto;
  white-space: nowrap;
  min-width: 0;
}
@container (max-width:925px) {
  button span {
    display: none;
  }
}
@container (max-width:735px) {
  .canvas-controls button,
  .canvas-controls select,
  .canvas-controls summary {
    padding: 0 7px;
    min-height: 37px;
  }
  .focus-step {
    max-width: 142px !important;
  }
  .edges {
    padding-inline: 3px;
  }
}
@media (max-width: 700px) {
  .canvas-controls {
    padding: 7px 8px;
    gap: 4px 6px;
  }
  .canvas-controls .focus-step {
    margin: 0 auto 0 0;
    flex: 1 0 115px;
  }
  .canvas-controls button,
  .canvas-controls summary,
  .canvas-controls select {
    font-size: 13px;
    min-height: 38px;
  }
  .path-summary {
    flex-direction: column;
    align-items: stretch;
    gap: 2px;
    padding: 7px 12px;
  }
  .path-summary span {
    white-space: normal;
  }
  .canvas-controls .remove {
    order: 2;
  }
  .canvas-controls .map-toggle {
    order: 1;
  }
}
.canvas-controls .mobile-zoom {
  display: none;
}
@media (max-width: 700px) {
  .canvas-controls .mobile-zoom {
    display: flex;
  }
  .canvas-controls .focus-step {
    width: 100px;
    min-width: 0;
    flex-basis: 100px;
    max-width: 170px !important;
  }
  .canvas-controls .remove {
    order: 0;
    margin-left: auto;
  }
  .canvas-controls .map-toggle {
    order: 0;
  }
  .canvas-controls button {
    padding-inline: 6px;
  }
}
</style>
