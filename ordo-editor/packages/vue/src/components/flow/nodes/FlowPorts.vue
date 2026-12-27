<script setup lang="ts">
import { computed, inject, watch } from 'vue';
import { Handle, Position, useNodeId, useVueFlow } from '@vue-flow/core';
import type { Step } from '@ordo-engine/editor-core';
import { conditionToString } from '@ordo-engine/editor-core';
import { geometryKey, sides, vertical, socketOffsets, type Box } from '../utils/direction';
import { useI18n } from '../../../locale';

const props = defineProps<{ step: Step }>();
const { t } = useI18n();
const graph = inject(geometryKey, null);
const id = useNodeId();
const { updateNodeInternals } = useVueFlow();
const direction = computed(() => graph?.direction.value ?? 'LR');
const ports = computed(() => {
  const step = props.step;
  const { input, output } = sides[direction.value];
  const across = vertical(direction.value);
  const centre = (box: Box) => (across ? box.x + box.width / 2 : box.y + box.height / 2);
  const box = graph?.boxes.value.get(id);
  const ends = new Map<string, number>();
  graph?.targets.value.get(id)?.forEach((target, handle) => {
    const to = graph.boxes.value.get(target);
    if (to) ends.set(handle, graph.bypass.value.get(id)?.get(handle) ?? centre(to));
  });
  const rows =
    step.type === 'decision'
      ? [
          ...step.branches.map((b) => ({ id: b.id, title: conditionToString(b.condition) })),
          { id: 'default', title: t('step.default') },
        ]
      : step.type === 'terminal'
        ? []
        : [{ id: 'output', title: t('step.next') }];
  const offsets = socketOffsets(
    rows.map((r) => r.id),
    box ? centre(box) : 0,
    ends
  );
  const items = [
    { key: 'input', pos: input, offset: 0.5, title: step.name, kind: 'exec' },
    ...rows.map((r) => ({
      key: r.id,
      pos: output,
      offset: offsets.get(r.id)!,
      title: r.title,
      kind: step.type === 'decision' && r.id !== 'default' ? 'branch' : 'exec',
    })),
  ];
  // Keep data pins separate from the execution path, including in reverse layouts.
  const fields =
    step.type === 'action' ? step.assignments : step.type === 'terminal' ? step.output : [];
  fields?.forEach((field, i) => {
    const n = fields.length;
    const slot =
      i < Math.ceil(n / 2)
        ? ((i + 1) * 0.5) / (Math.ceil(n / 2) + 1)
        : 0.5 + ((i - Math.ceil(n / 2) + 1) * 0.5) / (Math.floor(n / 2) + 1);
    items.push({
      key: 'data-in-' + field.name,
      pos: input,
      offset: slot,
      title: field.name,
      kind: 'data',
    });
    if (step.type === 'action')
      items.push({
        key: 'data-out-' + field.name,
        pos: output,
        offset: slot,
        title: field.name,
        kind: 'data',
      });
  });
  return items;
});
function style(side: Position, offset: number) {
  const pct = offset * 100 + '%';
  return {
    left: side === Position.Left ? '0%' : side === Position.Right ? '100%' : pct,
    top: side === Position.Top ? '0%' : side === Position.Bottom ? '100%' : pct,
    right: 'auto',
    bottom: 'auto',
    transform: 'translate(-50%,-50%)',
  };
}
// Vue Flow caches handle bounds even if the node's dimensions don't change.
watch(
  () => ports.value.map((p) => [p.key, p.pos, p.offset].join(':')).join('|'),
  () => updateNodeInternals([id]),
  { flush: 'post' }
);
</script>
<template>
  <Handle
    v-for="p in ports"
    :key="p.key"
    :type="p.pos === sides[direction].input ? 'target' : 'source'"
    :position="p.pos"
    :id="p.key"
    :title="p.title"
    :style="style(p.pos, p.offset)"
    class="ordo-port"
    :class="['port-' + p.kind, p.kind === 'data' ? 'pin-data' : 'pin-exec']"
  />
</template>
<style scoped>
.ordo-port.vue-flow__handle {
  width: 11px;
  height: 11px;
  border: 2px solid var(--ordo-bg-item, #fff);
  border-radius: 50%;
  background: var(--ordo-accent, #2563eb);
  z-index: 6;
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--ordo-accent) 32%, transparent);
}
.ordo-port.port-branch {
  background: var(--ordo-node-decision, #aa650e);
}
.ordo-port.port-data {
  width: 7px;
  height: 7px;
  border-radius: 2px;
  border-width: 1px;
  background: #73a6e8;
}
.ordo-port:hover {
  outline: 3px solid var(--ordo-accent-alpha);
}
</style>
