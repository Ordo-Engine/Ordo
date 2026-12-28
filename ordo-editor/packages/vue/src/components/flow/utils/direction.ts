import type { ComputedRef, InjectionKey, Ref } from 'vue';
import { Position } from '@vue-flow/core';
import type { LayoutDirection } from './layout';

export const sides = {
  LR: { input: Position.Left, output: Position.Right },
  RL: { input: Position.Right, output: Position.Left },
  TB: { input: Position.Top, output: Position.Bottom },
  BT: { input: Position.Bottom, output: Position.Top },
};
export function vertical(d: LayoutDirection) {
  return d === 'TB' || d === 'BT';
}
export function reverse(d: LayoutDirection) {
  return d === 'RL' || d === 'BT';
}

export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}
export interface GraphGeometry {
  direction: Ref<LayoutDirection>;
  boxes: ComputedRef<Map<string, Box>>;
  targets: ComputedRef<Map<string, Map<string, string>>>;
  incoming: ComputedRef<Map<string, string[]>>;
  bypass: ComputedRef<Map<string, Map<string, number>>>;
}
export const geometryKey: InjectionKey<GraphGeometry> = Symbol('ordo-flow-geometry');

// Sort sockets, never the authored branches. A continuation on the same
// track gets the centre, while the other sockets fan out towards their targets.
export function socketOffsets(ids: string[], source: number, targets: Map<string, number>) {
  const ordered = ids
    .map((id, index) => ({ id, index, delta: (targets.get(id) ?? source) - source }))
    .sort((a, b) => a.delta - b.delta || a.index - b.index);
  const centre = ordered.findIndex((p) => Math.abs(p.delta) < 2 && targets.has(p.id));
  const offsets = new Map<string, number>();
  ordered.forEach((p, i) => {
    let fraction = (i + 1) / (ordered.length + 1);
    if (centre >= 0) {
      if (i === centre) fraction = 0.5;
      else if (i < centre) fraction = ((i + 0.55) / (centre + 0.35)) * 0.5;
      else fraction = 1 - ((ordered.length - i - 0.45) / (ordered.length - centre - 0.65)) * 0.5;
    }
    offsets.set(p.id, fraction);
  });
  return offsets;
}

// Project horizontal logical ranks into screen coordinates. Node content stays
// upright, so the reflected axis must include each individual node's extent.
export function project(box: Box, end: number, direction: LayoutDirection): Box {
  const x = reverse(direction) ? end - box.x - box.width : box.x;
  return vertical(direction)
    ? { x: box.y, y: x, width: box.height, height: box.width }
    : { ...box, x };
}

// Reserve lanes for links that skip a rank occupied by another card on
// the same track. Overlapping spans alternate sides, avoiding a doubled line
// through the next decision. Coordinates here are independent of zoom.
export function bypassTracks(
  boxes: Map<string, Box>,
  targets: Map<string, Map<string, string>>,
  direction: LayoutDirection,
  /** Filled with both sides every link here could take, whether it got a lane or not. */
  choices: { source: string; port: string; sides: number[] }[] = []
) {
  const tracks = new Map<string, Map<string, number>>();
  const placed: { from: number; to: number; track: number }[] = [];
  const axis = (box: Box) => {
    const start = vertical(direction) ? box.y : box.x;
    const size = vertical(direction) ? box.height : box.width;
    const cross = vertical(direction) ? box.x : box.y;
    const across = vertical(direction) ? box.width : box.height;
    return {
      begin: reverse(direction) ? -start - size : start,
      end: reverse(direction) ? -start : start + size,
      cross,
      across,
      centre: cross + across / 2,
    };
  };
  const layout = new Map([...boxes].map(([id, b]) => [id, axis(b)]));
  const bySource = [...targets.entries()].sort(
    ([a], [b]) => (layout.get(a)?.begin ?? 0) - (layout.get(b)?.begin ?? 0)
  );
  for (const [source, ports] of bySource) {
    const start = layout.get(source);
    if (!start) continue;
    for (const [port, target] of ports) {
      const finish = layout.get(target);
      if (!finish) continue;
      const shift = finish.centre - start.centre;
      if (Math.abs(shift) > Math.max(finish.across, start.across)) {
        // Free to turn onto the target's own track right away.
        choices.push({ source, port, sides: [finish.centre] });
        continue;
      }
      const from = start.end,
        to = finish.begin;
      const middle = [...layout.values()].filter((b) => b.begin > from && b.end < to);
      if (
        !middle.some(
          (b) =>
            b.cross <= Math.max(start.centre, finish.centre) &&
            b.cross + b.across >= Math.min(start.centre, finish.centre)
        )
      )
        continue;
      const before = Math.min(...middle.map((b) => b.cross)) - 66;
      const after = Math.max(...middle.map((b) => b.cross + b.across)) + 66;
      choices.push({ source, port, sides: [before, after] });
      const occupied = (track: number) =>
        placed.some((r) => r.to > from && r.from < to && Math.abs(track - r.track) < 68);
      const lower = shift < -12 || occupied(before);
      const track = lower && !occupied(after) ? after : before;
      if (occupied(track)) continue;
      if (!tracks.has(source)) tracks.set(source, new Map());
      tracks.get(source)!.set(port, track);
      placed.push({ from, to, track });
    }
  }
  return tracks;
}
