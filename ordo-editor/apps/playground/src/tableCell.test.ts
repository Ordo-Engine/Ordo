import { createRenderer, h } from 'vue';
import { it, expect, vi } from 'vitest';
import OrdoTableCellEditor from '../../../packages/vue/src/components/table/OrdoTableCellEditor.vue';
import type { CellValue } from '@ordo-engine/editor-core';

// Exercise Vue's native number v-model directive in a tiny in-memory host.
// Assigning a string directly to the setup ref would hide numeric coercion.
function edit(modelValue: CellValue, contents: string, position = 0) {
  const controls: HTMLElement[] = [];
  const renderer = createRenderer<HTMLElement, HTMLElement>({
    createElement(tag) {
      const node = Object.assign(new EventTarget(), {
        tagName: tag.toUpperCase(),
        focus: vi.fn(),
      }) as unknown as HTMLElement;
      if (tag === 'input') controls.push(node);
      return node;
    },
    patchProp(el, key, _old, next) {
      if (key === 'onBlur') el.addEventListener('blur', next);
      else if (key === 'type' || key === 'value') Reflect.set(el, key, next);
    },
    createText: () => ({}) as HTMLElement,
    createComment: () => ({}) as HTMLElement,
    insert: () => {},
    remove: () => {},
    setElementText: () => {},
    setText: () => {},
    parentNode: () => null,
    nextSibling: () => null,
  });
  const changed = vi.fn();
  const app = renderer.createApp({
    render: () => h(OrdoTableCellEditor, { modelValue, fieldType: 'number', onChange: changed }),
  });
  app.mount({} as HTMLElement);
  const input = controls[position] as HTMLInputElement;
  input.value = contents;
  input.dispatchEvent(new Event('input'));
  input.dispatchEvent(new Event('blur'));
  app.unmount();
  return changed.mock.calls[0]?.[0];
}
it('commits numeric exact values including zero', () => {
  expect(edit({ type: 'exact', value: 8 }, '0')).toEqual({ type: 'exact', value: 0 });
});
it('commits both bounds while preserving an empty bound', () => {
  expect(edit({ type: 'range', min: 100 }, '150')).toMatchObject({
    type: 'range',
    min: 150,
    max: undefined,
  });
  expect(edit({ type: 'range', min: 100 }, '175.5', 1)).toMatchObject({
    type: 'range',
    min: 100,
    max: 175.5,
  });
});
