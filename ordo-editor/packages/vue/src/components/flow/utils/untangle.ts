import { bypassTracks, sides, socketOffsets, vertical, type Box } from './direction';
import { routeLink } from './routing';
import type { LayoutDirection } from './layout';

type Point = [number, number];
type Tracks = Map<string, Map<string, number>>;

export interface FlowGraph {
  boxes: Map<string, Box>;
  targets: Map<string, Map<string, string>>;
  incoming: Map<string, string[]>;
  direction: LayoutDirection;
  stepped: boolean;
}

interface Line {
  target: string;
  points: Point[];
  /** Where the label sits, as [left, top, right, bottom]. */
  label: [number, number, number, number];
}

/** Half the size of the widest usual label, with a little air. */
const LABEL = { x: 28, y: 12 };

/** The corners of a routed path. Curves are followed closely enough to tell what they cross. */
function trace(path: string): Point[] {
  const points: Point[] = [];
  for (const [, command, rest] of path.matchAll(/([MLQC])([^MLQC]*)/g)) {
    const n = (rest.match(/-?[\d.]+(?:e-?\d+)?/g) ?? []).map(Number);
    if (command === 'C') {
      const [x, y] = points[points.length - 1];
      for (let i = 1; i <= 12; i++) {
        const t = i / 12,
          s = 1 - t;
        const at = (a: number, b: number, c: number, d: number) =>
          a * s ** 3 + 3 * b * s * s * t + 3 * c * s * t * t + d * t ** 3;
        points.push([at(x, n[0], n[2], n[4]), at(y, n[1], n[3], n[5])]);
      }
    } else {
      for (let i = 0; i < n.length; i += 2) points.push([n[i], n[i + 1]]);
    }
  }
  return points;
}

/** The links leaving one card, as they would be drawn with these bypass tracks. */
function drawFrom(source: string, graph: FlowGraph, lanes?: Map<string, number>): Line[] {
  const { boxes, targets, incoming, direction, stepped } = graph;
  const box = boxes.get(source);
  if (!box) return [];
  const across = vertical(direction);
  const { input, output } = sides[direction];
  const middle = (b: Box) => (across ? b.x + b.width / 2 : b.y + b.height / 2);
  const socket = (b: Box, side: string, offset: number) => ({
    x: across ? b.x + b.width * offset : side === 'right' ? b.x + b.width : b.x,
    y: across ? (side === 'bottom' ? b.y + b.height : b.y) : b.y + b.height * offset,
  });
  const ports = targets.get(source)!;
  const ends = new Map<string, number>();
  for (const [port, target] of ports) {
    const to = boxes.get(target);
    if (to) ends.set(port, lanes?.get(port) ?? middle(to));
  }
  const offsets = socketOffsets([...ports.keys()], middle(box), ends);
  const lines: Line[] = [];
  for (const [port, target] of ports) {
    const to = boxes.get(target);
    if (!to) continue;
    const arrivals = incoming.get(target) ?? [];
    const { path, label } = routeLink(
      socket(box, output, offsets.get(port)!),
      socket(to, input, 0.5),
      output,
      stepped,
      boxes,
      source,
      target,
      arrivals.length <= 1 ? ports.size : 1,
      arrivals,
      lanes?.get(port)
    );
    lines.push({
      target,
      points: trace(path),
      label: [label.x - LABEL.x, label.y - LABEL.y, label.x + LABEL.x, label.y + LABEL.y],
    });
  }
  return lines;
}

/** Draws whole diagrams, redoing only the cards whose lanes changed. */
function drawer(graph: FlowGraph) {
  const drawn = new Map<string, Line[]>();
  return (tracks: Tracks) =>
    [...graph.targets.keys()].flatMap((source) => {
      const lanes = tracks.get(source);
      const key = JSON.stringify([source, ...(lanes ?? [])]);
      if (!drawn.has(key)) drawn.set(key, drawFrom(source, graph, lanes));
      return drawn.get(key)!;
    });
}

function turn(a: Point, b: Point, c: Point) {
  return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
}

function cross(a: Point[], b: Point[]) {
  for (let i = 1; i < a.length; i++) {
    for (let j = 1; j < b.length; j++) {
      const [p, q, r, s] = [a[i - 1], a[i], b[j - 1], b[j]];
      if (turn(p, q, r) * turn(p, q, s) < 0 && turn(r, s, p) * turn(r, s, q) < 0) return true;
    }
  }
  return false;
}

/** Whether two links run on top of each other for long enough to read as one. */
function share(a: Point[], b: Point[]) {
  for (let i = 1; i < a.length; i++) {
    for (let j = 1; j < b.length; j++) {
      for (const [along, over] of [
        [0, 1],
        [1, 0],
      ]) {
        const track = a[i][over];
        if ([a[i - 1], b[j], b[j - 1]].some((p) => Math.abs(p[over] - track) > 8)) continue;
        const [from, to] = [a, b].map((l, k) => {
          const n = k ? j : i;
          return [l[n - 1][along], l[n][along]].sort((x, y) => x - y);
        });
        if (Math.min(from[1], to[1]) - Math.max(from[0], to[0]) > 24) return true;
      }
    }
  }
  return false;
}

/** Whether a line passes under a label. Its segments are straight or short. */
function covers([left, top, right, bottom]: Line['label'], points: Point[]) {
  return points.some((p, i) => {
    if (!i) return false;
    const q = points[i - 1];
    return (
      Math.max(p[0], q[0]) > left &&
      Math.min(p[0], q[0]) < right &&
      Math.max(p[1], q[1]) > top &&
      Math.min(p[1], q[1]) < bottom
    );
  });
}

export function countCrossings(graph: FlowGraph, tracks: Tracks) {
  const lines = drawer(graph)(tracks);
  return lines.reduce(
    (sum, line, i) => sum + lines.slice(i + 1).filter((o) => cross(line.points, o.points)).length,
    0
  );
}

/** How hard two links are to tell apart. A crossing weighs more than a covered label. */
function clash(a: Line, b: Line) {
  let cost = 0;
  if (covers(a.label, b.points)) cost += 2;
  if (covers(b.label, a.points)) cost += 2;
  if (cross(a.points, b.points)) cost += 5;
  // Links to the same card join in front of it.
  if (a.target !== b.target && share(a.points, b.points)) cost += 3;
  return cost;
}

/** Scores whole diagrams, comparing the same two drawn links only once. */
function scorer({ boxes }: FlowGraph) {
  const pairs = new Map<Line, Map<Line, number>>();
  const alone = new Map<Line, number>();
  const onCards = ({ label: [left, top, right, bottom] }: Line) =>
    [...boxes.values()].filter(
      (b) => right > b.x && left < b.x + b.width && bottom > b.y && top < b.y + b.height
    ).length * 2;
  return (lines: Line[]) => {
    let cost = 0;
    lines.forEach((line, i) => {
      if (!alone.has(line)) {
        alone.set(line, onCards(line));
        pairs.set(line, new Map());
      }
      cost += alone.get(line)!;
      const known = pairs.get(line)!;
      for (let j = i + 1; j < lines.length; j++) {
        const other = lines[j];
        if (!known.has(other)) known.set(other, clash(line, other));
        cost += known.get(other)!;
      }
    });
    return cost;
  };
}

/** Past this many links the lanes stay where they are. */
const MAX_LINKS = 40;

/** Which of its possible sides each link took, or -1 to find its own way. */
export type Picks = Map<string, number>;

/**
 * Bypass tracks, with links moved to the other side of the cards, or left to find
 * their own way, wherever that makes the diagram easier to read. Given earlier
 * picks it only follows them, which is cheap enough while a card is dragged.
 */
export function untangledTracks(graph: FlowGraph, picks?: Picks): { tracks: Tracks; picks: Picks } {
  const choices: { source: string; port: string; sides: number[] }[] = [];
  const tracks = bypassTracks(graph.boxes, graph.targets, graph.direction, choices);
  type Choice = (typeof choices)[number];
  const get = ({ source, port }: Choice) => tracks.get(source)?.get(port);
  const set = ({ source, port }: Choice, track?: number) => {
    if (!tracks.has(source)) tracks.set(source, new Map());
    if (track === undefined) tracks.get(source)!.delete(port);
    else tracks.get(source)!.set(port, track);
  };
  const name = ({ source, port }: Choice) => JSON.stringify([source, port]);

  if (picks) {
    for (const choice of choices) {
      const pick = picks.get(name(choice));
      if (pick !== undefined) set(choice, choice.sides[pick]);
    }
    return { tracks, picks };
  }

  const links = [...graph.targets.values()].reduce((sum, ports) => sum + ports.size, 0);
  const draw = drawer(graph);
  const score = scorer(graph);
  let best = links > MAX_LINKS ? 0 : score(draw(tracks));
  const improve = (group: Choice[]) => {
    const kept = group.map(get);
    let found = kept;
    const attempt = (i: number) => {
      if (best === 0) return;
      if (i === group.length) {
        const cost = score(draw(tracks));
        if (cost < best) {
          best = cost;
          found = group.map(get);
        }
        return;
      }
      for (const track of new Set([kept[i], undefined, ...group[i].sides])) {
        set(group[i], track);
        attempt(i + 1);
      }
    };
    attempt(0);
    group.forEach((choice, i) => set(choice, found[i]));
  };
  for (const choice of choices) improve([choice]);
  // One side may only become free once another link has left it.
  if (choices.length <= 8) {
    choices.forEach((a, i) => choices.slice(i + 1).forEach((b) => improve([a, b])));
  }
  return {
    tracks,
    picks: new Map(choices.map((c) => [name(c), c.sides.indexOf(get(c) ?? NaN)])),
  };
}
