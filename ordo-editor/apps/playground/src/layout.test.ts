import { describe, it, expect } from 'vitest';
import { Position } from '@vue-flow/core';
import { Step, type RuleSet } from '@ordo-engine/editor-core';
import {
  applyDagreLayout,
  applyGroupBasedLayout,
  getNodeDimensions,
  type LayoutDirection,
} from '../../../packages/vue/src/components/flow/utils/layout';
import {
  rulesetToFlow,
  flowToRuleset,
  type FlowNode,
} from '../../../packages/vue/src/components/flow/utils/converter';
import { arrowPoints, routeLink } from '../../../packages/vue/src/components/flow/utils/routing';
import {
  sides,
  vertical,
  reverse,
  socketOffsets,
  bypassTracks,
  type Box,
} from '../../../packages/vue/src/components/flow/utils/direction';
import {
  countCrossings,
  untangledTracks,
} from '../../../packages/vue/src/components/flow/utils/untangle';
import { makeRefund, makeExamples, copy, quickField } from './scenarios';
import { ruleSignature, useWorkbench } from './composables/useWorkbench';
import { outline, newStep, moveToGroup, removeStep } from './ruleOutline';

const en = (_cn: string, english: string) => english;
const directions: LayoutDirection[] = ['LR', 'RL', 'TB', 'BT'];
function centre(node: FlowNode, direction: LayoutDirection) {
  const { width, height } = getNodeDimensions(node);
  const x = node.position.x + width / 2,
    y = node.position.y + height / 2;
  const along = vertical(direction) ? y : x;
  return { along: reverse(direction) ? -along : along, across: vertical(direction) ? x : y };
}
function chart(rule: RuleSet, direction: LayoutDirection) {
  const { nodes, edges, groups } = rulesetToFlow(rule);
  const result = rule.groups?.length
    ? applyGroupBasedLayout([...nodes, ...groups] as FlowNode[], edges, rule.groups, { direction })
    : { nodes: applyDagreLayout(nodes, edges, { direction }), groupUpdates: [] };
  return { ...result, edges, byId: new Map(result.nodes.map((n) => [n.id, n])) };
}

describe.each(directions)('flow orientation %s', (direction) => {
  it('keeps continuations aligned and orders sockets geometrically without changing execution order', () => {
    const rules = makeRefund(en).ruleset;
    const before = copy(rules);
    const { edges, nodes, byId } = chart(rules, direction);
    const ordered = ['frequency', 'window', 'limit', 'auto_refund'].map((id) =>
      centre(byId.get(id)!, direction)
    );
    for (let i = 1; i < ordered.length; i++) {
      expect(ordered[i].along).toBeGreaterThan(ordered[i - 1].along);
      expect(ordered[i].across).toBe(ordered[0].across);
    }
    for (const id of ['frequency', 'window', 'limit']) {
      const source = centre(byId.get(id)!, direction);
      const incoming = edges.filter((e) => e.source === id);
      const positions = new Map(
        incoming.map((e) => [e.sourceHandle!, centre(byId.get(e.target)!, direction).across])
      );
      const offsets = socketOffsets([...positions.keys()], source.across, positions);
      const [first, second] = [...positions.keys()];
      expect(Math.sign(offsets.get(first)! - offsets.get(second)!)).toBe(
        Math.sign(positions.get(first)! - positions.get(second)!)
      );
      expect(offsets.get(id === 'limit' ? 'within_limit' : 'default')).toBe(0.5);
    }
    expect(ruleSignature(flowToRuleset(nodes, edges, rules.config, rules.startStepId))).toEqual(
      ruleSignature(rules)
    );
    expect(rules).toEqual(before);
    expect(sides[direction].input).toBe(
      { LR: Position.Left, RL: Position.Right, TB: Position.Top, BT: Position.Bottom }[direction]
    );
  });
  it('uses group bounds in both axes and places joins after every predecessor', () => {
    for (const { ruleset } of makeExamples(en).filter((f) => !!f.ruleset.groups?.length)) {
      const { byId, edges, groupUpdates } = chart(ruleset, direction);
      for (const e of edges)
        expect(centre(byId.get(e.target)!, direction).along).toBeGreaterThan(
          centre(byId.get(e.source)!, direction).along
        );
      for (const group of groupUpdates) {
        const { position, size } = group;
        for (const id of ruleset.groups!.find((g) => g.id === group.id)!.stepIds) {
          const node = byId.get(id)!;
          const dim = getNodeDimensions(node);
          expect(node.position.x).toBeGreaterThanOrEqual(position!.x);
          expect(node.position.y).toBeGreaterThanOrEqual(position!.y);
          expect(node.position.x + dim.width).toBeLessThanOrEqual(position!.x + size!.width);
          expect(node.position.y + dim.height).toBeLessThanOrEqual(position!.y + size!.height);
        }
      }
    }
  });
  it('points the arrow tip towards the actual entry side', () => {
    const [a, tip, c] = arrowPoints({ x: 0, y: 0 }, sides[direction].input)
      .split(' ')
      .map((pt) => pt.split(',').map(Number));
    const axis = vertical(direction) ? 1 : 0;
    expect(a[axis]).toBe(c[axis]);
    expect(Math.sign(tip[axis] - a[axis])).toBe(reverse(direction) ? -1 : 1);
    expect(Math.abs(tip[axis])).toBeLessThan(Math.abs(a[axis]));
  });
});
it('maps arbitrary branch destinations, not labels or array order, to physical ports', () => {
  const ids = ['vip', 'priority', 'normal', 'default'];
  const sockets = socketOffsets(
    ids,
    100,
    new Map([
      ['vip', 280],
      ['priority', 40],
      ['normal', 100],
      ['default', 210],
    ])
  );
  expect([...sockets.keys()]).toEqual(['priority', 'normal', 'default', 'vip']);
  expect([...sockets.values()]).toEqual([...sockets.values()].sort((a, b) => a - b));
  expect(ids).toEqual(['vip', 'priority', 'normal', 'default']);
});
it('routes around an intervening node in both line styles', () => {
  for (const stepped of [true, false]) {
    const route = routeLink(
      { x: 0, y: 0 },
      { x: 450, y: 0 },
      Position.Right,
      stepped,
      new Map([['obstacle', { x: 100, y: -45, width: 210, height: 90 }]]),
      'a',
      'b'
    );
    expect(Math.abs(route.label.y)).toBeGreaterThan(45);
    expect(route.path).not.toContain('NaN');
  }
});
it('keeps the outer elbow behind the inner one when step links merge', () => {
  const elbow = (offset: number) => {
    const { path } = routeLink(
      { x: 0, y: offset },
      { x: 185, y: 0 },
      Position.Right,
      true,
      new Map(),
      'source',
      'join',
      1,
      ['near', 'far']
    );
    return Number(path.split(' Q')[1].split(',')[0]);
  };
  expect(elbow(200)).toBeGreaterThan(elbow(12));
  expect(elbow(-200)).toBeGreaterThan(elbow(-12));
});
it('places labels of a wide split on distinct target tracks with room for arrowheads', () => {
  for (const step of [true, false]) {
    for (const y of [-200, -60, 60, 200]) {
      const { label } = routeLink(
        { x: 0, y: 0 },
        { x: 165, y },
        Position.Right,
        step,
        new Map(),
        'split',
        String(y),
        4
      );
      expect(label.y).toBe(y);
      expect(165 - label.x).toBeGreaterThan(42);
    }
  }
});
it('keeps edited conditions, preferences and the authored step order through repeated layouts', () => {
  const api = useWorkbench(en);
  const next = copy(api.active.value.ruleset);
  quickField(next, 'refund')!.value = 200;
  api.changeRule(next);
  api.view.value = 'flow';
  for (const dir of [...directions, 'LR', 'BT'] as LayoutDirection[]) {
    const { byId } = chart(api.active.value.ruleset, dir);
    api.changeRule({
      ...next,
      config: { ...next.config, metadata: { _flowLayoutDirection: dir, _flowEdgeStyle: 'step' } },
      steps: next.steps.map((s) => ({ ...s, position: byId.get(s.id)!.position })),
    });
    expect(api.active.value.undo).toHaveLength(1);
    expect(quickField(api.active.value.ruleset, 'refund')?.value).toBe(200);
    expect(api.active.value.ruleset.config.metadata?._flowLayoutDirection).toBe(dir);
  }
});
it('reads each branch with its own target and keeps groups consistent when editing', () => {
  const rs = makeRefund(en).ruleset;
  const step = newStep(rs, 'terminal', 'Manual');
  const group = {
    id: 'new',
    name: 'Group',
    stepIds: [],
    position: { x: 0, y: 0 },
    size: { width: 250, height: 180 },
  };
  const groups = moveToGroup([group], step.id, group.id);
  expect(groups[0].stepIds).toEqual([step.id]);
  const expanded = { ...rs, groups, steps: [...rs.steps, step] };
  const rows = outline(expanded, en);
  expect(rows[0].paths[0].label).toContain('refunds_90d');
  expect(rows[0].paths[1].next).toBe('Check return window');
  const deleted = removeStep(expanded, step.id);
  expect(deleted.groups![0].stepIds).toEqual([]);
  expect(rs.steps.length).toBe(7);
  const detached = removeStep(rs, 'window');
  expect((detached.steps[0] as ReturnType<typeof Step.decision>).defaultNextStepId).toBe('');
});

describe('links that skip cards', () => {
  // A column of four cards above three results, sized as they are on screen.
  const cards: [string, number, number, number, number][] = [
    ['amount', 322.5, 106, 240, 100],
    ['score', 345.5, 318, 194, 100],
    ['device', 329, 612, 227, 76],
    ['verify', 352.5, 800, 180, 161],
    ['pass', 136, 1180, 160, 147],
    ['pending', 360, 1155, 165, 172],
    ['block', 589, 1180, 160, 147],
  ];
  const links: Record<string, Record<string, string>> = {
    amount: { very_high: 'block', high: 'score', default: 'device' },
    score: { high: 'block', medium: 'verify', default: 'device' },
    device: { new: 'verify', default: 'pass' },
    verify: { output: 'pending' },
  };
  function graph(direction: LayoutDirection, stepped: boolean) {
    const boxes = new Map<string, Box>(
      cards.map(([id, across, along, width, height]) => {
        const y = reverse(direction) ? 1400 - along - height : along;
        return [id, { x: across, y, width, height }];
      })
    );
    const targets = new Map(
      Object.entries(links).map(([id, ports]) => [id, new Map(Object.entries(ports))])
    );
    const incoming = new Map<string, string[]>();
    for (const [source, ports] of targets) {
      for (const target of ports.values()) {
        incoming.set(target, [...(incoming.get(target) ?? []), source]);
      }
    }
    return { boxes, targets, incoming, direction, stepped };
  }

  it.each([
    ['TB', false],
    ['TB', true],
    ['BT', false],
    ['BT', true],
  ] as [LayoutDirection, boolean][])('do not cross going %s, stepped %s', (direction, stepped) => {
    const flow = graph(direction, stepped);
    const plain = bypassTracks(flow.boxes, flow.targets, direction);
    expect(countCrossings(flow, plain)).toBeGreaterThan(0);
    expect(countCrossings(flow, untangledTracks(flow).tracks)).toBe(0);
  });

  it('keep their sides while a card is dragged', () => {
    const flow = graph('TB', false);
    const { tracks, picks } = untangledTracks(flow);
    expect(untangledTracks(flow, picks).tracks).toEqual(tracks);

    flow.boxes.set('device', { ...flow.boxes.get('device')!, x: 349 });
    const moved = untangledTracks(flow, picks).tracks;
    const side = (lanes: typeof tracks) => Math.sign(lanes.get('score')!.get('medium')! - 442.5);
    expect(side(moved)).toBe(side(tracks));
  });
});
