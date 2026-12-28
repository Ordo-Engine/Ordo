import { createRenderer, h, nextTick } from 'vue';
import { expect, it, vi } from 'vitest';
import { DecisionTable, type CellValue } from '@ordo-engine/editor-core';
import OrdoDecisionTable from '../../../packages/vue/src/components/table/OrdoDecisionTable.vue';
import OrdoTableCellEditor from '../../../packages/vue/src/components/table/OrdoTableCellEditor.vue';

// A tiny in-memory host: enough of a DOM to find elements, read text and fire events.
class Node extends EventTarget {
  children: Node[] = [];
  props: Record<string, any> = {};
  parent: Node | null = null;
  value: any = '';
  constructor(
    public tag: string,
    public text = ''
  ) {
    super();
  }
  // Vue's v-model directives set these up on real inputs.
  focus() {}
  setAttribute(key: string, value: any) {
    this.props[key] = value;
  }
  get options() {
    return this.all('option');
  }
  all(tag: string): Node[] {
    return this.children.flatMap((c) => (c.tag === tag ? [c, ...c.all(tag)] : c.all(tag)));
  }
  get textContent(): string {
    return this.text + this.children.map((c) => c.textContent).join('');
  }
  byClass(name: string): Node[] {
    return this.children.flatMap((c) => [
      ...(String(c.props.class ?? '')
        .split(' ')
        .includes(name)
        ? [c]
        : []),
      ...c.byClass(name),
    ]);
  }
  fire(type: string, value?: unknown) {
    if (value !== undefined) this.value = value;
    this.dispatchEvent(new Event(type));
  }
}
// v-model asks which element has the focus.
vi.stubGlobal('document', { activeElement: null });
const { createApp } = createRenderer<Node, Node>({
  createElement: (tag) => new Node(tag),
  createText: (text) => new Node('#text', text),
  createComment: () => new Node('#comment'),
  setText: (node, text) => void (node.text = text),
  setElementText: (node, text) => void (node.children = [new Node('#text', text)]),
  insert(node, parent, anchor) {
    node.parent = parent;
    const at = anchor ? parent.children.indexOf(anchor) : -1;
    parent.children.splice(at < 0 ? parent.children.length : at, 0, node);
  },
  remove(node) {
    node.parent?.children.splice(node.parent.children.indexOf(node), 1);
  },
  insertStaticContent(_html, parent, anchor) {
    const node = new Node('#static');
    node.parent = parent;
    parent.children.splice(
      anchor ? parent.children.indexOf(anchor) : parent.children.length,
      0,
      node
    );
    return [node, node];
  },
  parentNode: (node) => node.parent,
  nextSibling: (node) => node.parent?.children[node.parent.children.indexOf(node) + 1] ?? null,
  patchProp(node, key, previous, next) {
    if (/^on[A-Z]/.test(key)) {
      const type = key.slice(2).toLowerCase();
      if (previous) node.removeEventListener(type, previous);
      if (next) node.addEventListener(type, next);
    } else if (key === 'value') node.value = next;
    else node.props[key] = next;
  },
});
function mount(component: any, props: Record<string, unknown>) {
  const root = new Node('root');
  const app = createApp({ render: () => h(component, props) });
  app.mount(root);
  return root;
}

function table(hitPolicy = 'first') {
  const amount = DecisionTable.createInputColumn('$.amount', 'Amount', 'string');
  const fee = DecisionTable.createOutputColumn('fee', 'Fee', 'string');
  const row = DecisionTable.createRow(1);
  row.inputValues[amount.id] = { type: 'exact', value: '100' };
  row.outputValues[fee.id] = { type: 'exact', value: '5' };
  const value = {
    ...DecisionTable.emptyTable(),
    inputColumns: [amount],
    outputColumns: [fee],
    rows: [row],
  };
  return { ...value, hitPolicy } as DecisionTable;
}

it('lets input and output columns be typed, and converts their values', () => {
  const change = vi.fn();
  const value = table();
  const root = mount(OrdoDecisionTable, { modelValue: value, onChange: change });
  const [input, output] = root.byClass('ordo-decision-table__col-type');
  expect(input.options.map((o) => o.props.value ?? o.value)).toEqual([
    'string',
    'number',
    'boolean',
  ]);

  input.fire('change', 'number');
  let next = change.mock.calls[0][0] as DecisionTable;
  expect(next.inputColumns[0].type).toBe('number');
  expect(next.rows[0].inputValues[value.inputColumns[0].id]).toEqual({ type: 'exact', value: 100 });
  expect(next.outputColumns).toEqual(value.outputColumns);

  output.fire('change', 'number');
  next = change.mock.calls[1][0] as DecisionTable;
  expect(next.rows[0].outputValues[value.outputColumns[0].id]).toEqual({ type: 'exact', value: 5 });
});

it('only offers the hit policy that runs, and says so when a table has another one', () => {
  const policies = (root: Node) =>
    root.byClass('ordo-table-toolbar__select')[0].options.map((o) => ({
      value: o.props.value ?? o.value,
      disabled: !!o.props.disabled,
    }));
  const good = mount(OrdoDecisionTable, { modelValue: table() });
  expect(policies(good)).toEqual([{ value: 'first', disabled: false }]);
  expect(good.byClass('ordo-decision-table__notice')).toHaveLength(0);

  const change = vi.fn();
  const bad = mount(OrdoDecisionTable, { modelValue: table('collect'), onChange: change });
  expect(policies(bad)).toEqual([
    { value: 'collect', disabled: true },
    { value: 'first', disabled: false },
  ]);
  expect(bad.byClass('ordo-decision-table__notice')[0].textContent).toContain('Collect');
  expect(change).not.toHaveBeenCalled();
});

function editor(modelValue: CellValue, fieldType: string, props = {}) {
  const change = vi.fn();
  const root = mount(OrdoTableCellEditor, { modelValue, fieldType, onChange: change, ...props });
  const modes = () => root.byClass('ordo-cell-editor__type-btn');
  return {
    root,
    change,
    modes,
    mode: (label: string) => modes().find((m) => m.textContent.trim() === label),
  };
}

it('does not rewrite a value that was only looked at', () => {
  // Text in a column that was typed as a number still means text.
  const { root, change } = editor({ type: 'exact', value: '100' }, 'number');
  root.all('input')[0].fire('blur');
  expect(change).not.toHaveBeenCalled();
});

it('treats an emptied number as any value instead of empty text', () => {
  const { root, change } = editor({ type: 'exact', value: 8 }, 'number');
  root.all('input')[0].fire('input', '');
  root.all('input')[0].fire('blur');
  expect(change).toHaveBeenCalledWith({ type: 'any' });
});

it('refuses text in a list of numbers', () => {
  const { root, change } = editor({ type: 'in', values: [1] }, 'number');
  const input = root.all('input')[0];
  input.fire('input', '1, two');
  input.fire('blur');
  expect(change).not.toHaveBeenCalled();
  input.fire('input', '1, 2');
  input.fire('blur');
  expect(change).toHaveBeenCalledWith({ type: 'in', values: [1, 2] });
});

it('stores the boolean it shows when a cell becomes exact', async () => {
  const { change, mode } = editor({ type: 'any' }, 'boolean');
  mode('Exact')!.fire('click');
  await nextTick();
  expect(change).toHaveBeenCalledWith({ type: 'exact', value: false });
});

it('keeps the bound a range was saved with', () => {
  // A missing flag compiles as inclusive.
  const { root, change } = editor({ type: 'range', min: 1, max: 9 }, 'number');
  const [min] = root.all('input');
  min.fire('input', '2');
  min.fire('blur');
  expect(change.mock.calls[0][0]).toMatchObject({ min: 2, max: 9, maxInclusive: true });
});

it('offers ranges for number inputs only, never for outputs', () => {
  const labels = (type: string, props = {}) =>
    editor({ type: 'any' }, type, props)
      .modes()
      .map((m) => m.textContent.trim());
  expect(labels('number')).toContain('Range');
  expect(labels('string')).not.toContain('Range');
  expect(labels('number', { output: true })).toEqual(['Exact', 'Any', 'Expression']);
});
