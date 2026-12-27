import { Position } from '@vue-flow/core';
import type { Box } from './direction';

interface Point {
  x: number;
  y: number;
}
interface Segment extends Point {
  u: number;
  v: number;
}

// Work in a local coordinate system where every link travels to the right.
// The same clearance and arrow calculations then apply to all four directions.
function axes(side: Position) {
  const dx = side === Position.Left ? -1 : side === Position.Right ? 1 : 0;
  const dy = side === Position.Top ? -1 : side === Position.Bottom ? 1 : 0;
  const project = ({ x, y }: Point) => ({
    x: dx * x + dy * y,
    y: Math.abs(dx) * y + Math.abs(dy) * x,
  });
  const unproject = ({ x, y }: Point) => ({
    x: dx * x + Math.abs(dy) * y,
    y: dy * x + Math.abs(dx) * y,
  });
  return { project, unproject };
}

function rounded(points: Point[], radius: number) {
  let result = 'M' + points[0].x + ',' + points[0].y;
  for (let i = 1; i < points.length - 1; i++) {
    const a = points[i - 1],
      b = points[i],
      c = points[i + 1];
    const r = Math.min(
      radius,
      Math.hypot(a.x - b.x, a.y - b.y) / 2,
      Math.hypot(b.x - c.x, b.y - c.y) / 2
    );
    const towards = (p: Point) => [b.x + Math.sign(p.x - b.x) * r, b.y + Math.sign(p.y - b.y) * r];
    result += ' L' + towards(a) + ' Q' + [b.x, b.y] + ' ' + towards(c);
  }
  const end = points[points.length - 1];
  return result + ' L' + [end.x, end.y];
}

function intersects(a: Point, b: Point, box: Segment) {
  return (
    Math.max(a.x, b.x) > box.x &&
    Math.min(a.x, b.x) < box.u &&
    Math.max(a.y, b.y) > box.y &&
    Math.min(a.y, b.y) < box.v
  );
}
export function arrowPoints(target: Point, side: Position) {
  const { project, unproject } = axes(side);
  const { x, y } = project(target);
  return [
    { x: x + 12, y: y - 5 },
    { x: x + 1, y },
    { x: x + 12, y: y + 5 },
  ]
    .map((p) => {
      const pt = unproject(p);
      return [pt.x, pt.y].join(',');
    })
    .join(' ');
}

export function routeLink(
  from: Point,
  to: Point,
  side: Position,
  stepped: boolean,
  boxes: Map<string, Box>,
  source: string,
  target: string,
  fan = 1,
  arrivals: string[] = [],
  bypass?: number
) {
  const { project, unproject } = axes(side);
  const a = project(from),
    tip = project(to);
  // When several branches leave one decision, reserve a short, straight
  // approach for the label on each distinct target track.
  const fanOut = fan > 2 && tip.x - a.x >= 90 && tip.x - a.x < 360;
  const merge = arrivals.length > 1 && tip.x - a.x > 112 && tip.x - a.x < 360;
  const reserve = fanOut ? Math.min((tip.x - a.x) * 0.44, 76) : merge ? 48 : 0;
  const b = { x: tip.x - reserve, y: tip.y };
  const extension = reserve ? ' L' + to.x + ',' + to.y : '';
  const landing = unproject({ x: tip.x - reserve * 0.68, y: tip.y });
  const gap = b.x - a.x;
  const span = b.y - a.y;
  const obstacles: Segment[] = [];
  for (const [id, box] of boxes) {
    const p = project(box),
      q = project({ x: box.x + box.width, y: box.y + box.height });
    const margin = id === source || id === target ? 0 : 16;
    obstacles.push({
      x: Math.min(p.x, q.x) - margin,
      y: Math.min(p.y, q.y) - margin,
      u: Math.max(p.x, q.x) + margin,
      v: Math.max(p.y, q.y) + margin,
    });
  }
  const mid = { x: a.x + gap / 2, y: a.y + span / 2 };
  // The outermost split leaves first. At a merge the order is reversed:
  // the outermost elbow must not cut across a nearer source's outgoing stub.
  const split = 0.25 + 0.48 / (1 + Math.abs(span) / 170);
  const turn = a.x + gap * (merge && stepped ? 1 - split : split);
  const p = { x: turn, y: a.y },
    q = { x: turn, y: b.y };

  // Cards in the destination rank can overlap the link's bounding box while
  // being well outside the actual curve. Test the shape, not that rectangle.
  const cubic = (t: number) => {
    const s = 1 - t;
    return {
      x: a.x * s ** 3 + 3 * turn * s * t + b.x * t ** 3,
      y: a.y * s * s * (1 + 2 * t) + b.y * t * t * (3 - 2 * t),
    };
  };
  const segments = stepped ? [a, p, q, b] : Array.from({ length: 17 }, (_, i) => cubic(i / 16));
  const blocked =
    bypass !== undefined ||
    gap < 32 ||
    obstacles.some(
      (o) =>
        o.u > a.x + 4 &&
        o.x < b.x - 4 &&
        intersects(a, b, o) &&
        segments.some((v, i) => i > 0 && intersects(segments[i - 1], v, o))
    );
  if (blocked) {
    // Jumping a rank, a return edge or a manual drag may put another card in
    // the route. Use a clear channel at a row boundary with space for the label.
    const left = a.x + (bypass !== undefined && Math.abs(span) < 64 ? 48 : 21),
      right = b.x - 25;
    // Prefer separate lanes for long links arriving at the same input.
    // The outermost source can approach along the target's own track.
    const outer = arrivals.some((id) => {
      const box = boxes.get(id);
      return box && project(box).x > a.x;
    });
    const candidates = obstacles.flatMap((o) => [o.y - 28, o.v + 28]);
    candidates.sort((p, q) => Math.abs(p - mid.y) - Math.abs(q - mid.y));
    if (Math.abs(span) > 96 && arrivals.length > 1) {
      candidates.unshift(outer ? b.y : b.y - Math.sign(span) * 64);
    }
    if (bypass !== undefined) candidates.unshift(bypass);
    for (const y of candidates) {
      const p = { x: left, y: a.y },
        q = { x: left, y },
        r = { x: right, y },
        s = { x: right, y: b.y };
      if (obstacles.some((o) => intersects(p, q, o) || intersects(q, r, o) || intersects(r, s, o)))
        continue;
      return {
        path: rounded([a, p, q, r, s, b].map(unproject), stepped ? 8 : 21) + extension,
        label: fanOut ? landing : unproject({ x: gap > 300 ? left + 75 : mid.x, y }),
      };
    }
  }
  const point = (v: Point) => {
    const { x, y } = unproject(v);
    return x + ',' + y;
  };
  // Align the last few pixels with the target. Subpixel differences in
  // measured centres must not make a converging path cross its own arrow.
  if (Math.abs(span) < 1)
    return {
      path: 'M' + point(a) + ' L' + point({ x: a.x + gap / 2, y: b.y }) + ' L' + point(tip),
      label: fanOut ? landing : unproject(mid),
    };
  if (stepped)
    return {
      path: rounded([a, p, q, b].map(unproject), 9) + extension,
      label: fanOut ? landing : unproject({ x: turn, y: mid.y }),
    };
  // On a long unobstructed curve, join the destination track before the
  // shorter incoming curve. Both links then approach the port head-on.
  const tail = arrivals.length > 1 && gap >= 360 ? 96 : 0;
  const path =
    'M' + point(a) + ' C' + point(p) + ' ' + point(q) + ' ' + point({ x: b.x - tail, y: b.y });
  return {
    path: path + (tail ? ' L' + point(tip) : extension),
    label: fanOut ? landing : unproject({ x: 0.25 * (mid.x - tail / 2) + 0.75 * turn, y: mid.y }),
  };
}
