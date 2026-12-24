// Scratch patterns as numbers: what the editor does to them, the engine's
// limits (crates/dj-engine/src/scratch.rs has the same maths), and where the
// record is while one runs. No DOM and no Tauri here, so all of it is tested.
import { folderName, formatTime } from "./format.ts";
import type { BankPad, DeckSnapshot, LoadPoint, ScratchPattern, Stroke, StrokeCurve } from "./types.ts";

export const MAX_STROKES = 64;
export const MAX_CUTS = 32;
export const MAX_BEATS = 16;
/** The shortest stroke, beats. */
export const MIN_BEATS = 1 / 64;
/** The longest way of one stroke, beats of record. */
export const MAX_TRAVEL = 4;
/** Beats of record in a beat. */
export const MAX_SPEED = 8;
export const MAX_PATTERNS = 64;
export const MAX_BANKS = 32;
export const NAME_MAX = 24;
export const PAD_NAME_MAX = 32;
/** The run the editor listens to (the pads are 0…7). */
export const TRY_RUN = 100;
export const LENGTHS = [1 / 2, 1, 2, 4, 8, 16];

export const CURVES: readonly { id: StrokeCurve; label: string }[] = [
  { id: "even", label: "Ровно" },
  { id: "smooth", label: "Плавно" },
  { id: "early", label: "Резкий старт" },
  { id: "late", label: "Разгон" },
];

/** What of a pattern has a shape. */
export type Shape = Pick<ScratchPattern, "strokes" | "closed">;
/** An end of a stroke: the first one, at 0, is where the record was. */
export interface Node {
  beat: number;
  travel: number;
}

const EPS = 1e-9;
const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

/** To the editor's grid: 1/16, or 1/64 with Shift. */
export const gridStep = (fine: boolean) => (fine ? 1 / 64 : 1 / 16);
export const snap = (v: number, fine: boolean) => Math.round(v / gridStep(fine)) * gridStep(fine);

/** How far through its way a stroke is after `x` (0…1) of its time. */
export function curveAt(c: StrokeCurve, x: number): number {
  switch (c) {
    case "smooth":
      return x * x * (3 - 2 * x);
    case "early":
      return 1 - (1 - x) * (1 - x);
    case "late":
      return x * x;
    default:
      return x;
  }
}

/** Beats the whole pattern takes. */
export const length = (p: Shape) => p.strokes.reduce((n, s) => n + s.beats, 0);

/** Where the record is at `beat`, beats of record from where it was. */
export function travelAt(p: Shape, beat: number): number {
  let at = 0;
  let sum = 0;
  for (const s of p.strokes) {
    if (beat < at + s.beats) return beat <= at ? sum : sum + s.travel * curveAt(s.curve, (beat - at) / s.beats);
    at += s.beats;
    sum += s.travel;
  }
  return sum;
}

/** The fader is shut at `beat`. */
export const closedAt = (p: Shape, beat: number) => p.closed.some(([a, b]) => beat >= a && beat < b);

/** The stroke running at `beat` (the last one past the end). */
export function strokeAt(p: Shape, beat: number): number {
  let at = 0;
  for (let k = 0; k < p.strokes.length; k++) {
    at += p.strokes[k].beats;
    if (beat < at) return k;
  }
  return p.strokes.length - 1;
}

/** When stroke `k` starts and ends. */
export function spanOf(p: Shape, k: number): [number, number] {
  let at = 0;
  for (let i = 0; i < k; i++) at += p.strokes[i].beats;
  return [at, at + (p.strokes[k]?.beats ?? 0)];
}

/** The ends of the strokes, from the start on: one more than there are strokes. */
export function nodes(p: Shape): Node[] {
  const out: Node[] = [{ beat: 0, travel: 0 }];
  for (const s of p.strokes) {
    const last = out[out.length - 1];
    out.push({ beat: last.beat + s.beats, travel: last.travel + s.travel });
  }
  return out;
}

export function fromNodes(list: Node[], curves: StrokeCurve[]): Stroke[] {
  return list.slice(1).map((n, i) => ({ beats: n.beat - list[i].beat, travel: n.travel - list[i].travel, curve: curves[i] ?? "smooth" }));
}

const withNodes = <P extends Shape>(p: P, list: Node[], curves: StrokeCurve[]): P => ({ ...p, strokes: fromNodes(list, curves) });

/** Where a point at `beat` may be, between its neighbours: no stroke longer
 * or faster than the engine takes. Empty (lo > hi) when nothing will do. */
function reach(prev: Node, next: Node | undefined, beat: number): [number, number] {
  const a = Math.min(MAX_TRAVEL, MAX_SPEED * (beat - prev.beat));
  if (!next) return [prev.travel - a, prev.travel + a];
  const b = Math.min(MAX_TRAVEL, MAX_SPEED * (next.beat - beat));
  return [Math.max(prev.travel - a, next.travel - b), Math.min(prev.travel + a, next.travel + b)];
}

/** `travel` on the grid and within [lo, hi]; between two lines of the grid
 * if none is in there. */
function settle(travel: number, lo: number, hi: number, step: number): number {
  const a = Math.ceil(lo / step - EPS) * step;
  const b = Math.floor(hi / step + EPS) * step;
  if (a > b + EPS) return clamp(travel, lo, hi);
  return clamp(Math.round(travel / step) * step, a, b);
}

/** Point `i` (1…) moved to `beat` and `travel`, as near as the order, the
 * grid and the limits let it. The last point keeps its beat: the length is
 * set elsewhere. */
export function moveNode<P extends Shape>(p: P, i: number, beat: number, travel: number, fine = false): P {
  const list = nodes(p);
  if (i < 1 || i >= list.length || !Number.isFinite(beat) || !Number.isFinite(travel)) return p;
  const step = gridStep(fine);
  const prev = list[i - 1];
  const next = list[i + 1];
  const was = list[i];
  let b = was.beat;
  if (next) {
    // On a line of the grid between the neighbours, if there is one.
    const lo = Math.ceil((prev.beat + MIN_BEATS) / step - EPS) * step;
    const hi = Math.floor((next.beat - MIN_BEATS) / step + EPS) * step;
    if (lo <= hi + EPS) b = clamp(Math.round(beat / step) * step, lo, hi);
    // Two long ways either side of it: back toward where it was, which will do.
    for (let r = reach(prev, next, b); r[0] > r[1] + EPS; r = reach(prev, next, b)) {
      if (Math.abs(was.beat - b) <= step) {
        b = was.beat;
        break;
      }
      b += Math.sign(was.beat - b) * step;
    }
  }
  const [lo, hi] = reach(prev, next, b);
  list[i] = { beat: b, travel: settle(travel, lo, hi, step) };
  return withNodes(p, list, p.strokes.map((s) => s.curve));
}

/** A point put at `beat`, `travel`: the stroke there becomes two, both with
 * its curve. Unchanged when there is no room for one. `at` gets its index. */
export function addNode<P extends Shape>(p: P, beat: number, travel: number, fine = false, at?: { index: number }): P {
  if (p.strokes.length >= MAX_STROKES) return p;
  const list = nodes(p);
  const k = strokeAt(p, beat);
  if (k < 0 || !(beat > 0)) return p;
  const [a, b] = [list[k].beat, list[k + 1].beat];
  if (b - a < 2 * MIN_BEATS - EPS) return p;
  const mid = clamp(beat, a + MIN_BEATS, b - MIN_BEATS);
  list.splice(k + 1, 0, { beat: mid, travel: travelAt(p, mid) });
  const curves = p.strokes.map((s) => s.curve);
  curves.splice(k, 0, curves[k]);
  if (at) at.index = k + 1;
  // Put on the line first, where the curve may be faster than a stroke can
  // be: moving it sets both strokes right.
  return moveNode(withNodes(p, list, curves), k + 1, beat, travel, fine);
}

/** Point `i` taken away: the strokes either side become one. The start and
 * the end stay, and so does a point the way would be too long without. */
export function removeNode<P extends Shape>(p: P, i: number): P {
  if (i < 1 || i >= p.strokes.length) return p;
  const list = nodes(p);
  if (Math.abs(list[i + 1].travel - list[i - 1].travel) > MAX_TRAVEL + EPS) return p;
  list.splice(i, 1);
  return withNodes(p, list, p.strokes.map((s) => s.curve).filter((_, k) => k !== i));
}

/** The pattern made `beats` long: cut off, or with the record held still at the end. */
export function setLength<P extends Shape>(p: P, beats: number): P {
  const want = clamp(beats, MIN_BEATS, MAX_BEATS);
  const now = length(p);
  if (Math.abs(want - now) < EPS || !p.strokes.length) return p;
  let strokes = p.strokes.map((s) => ({ ...s }));
  if (want > now) {
    const last = strokes[strokes.length - 1];
    if (last.travel === 0 || want - now < MIN_BEATS || strokes.length >= MAX_STROKES) last.beats += want - now;
    else strokes.push({ beats: want - now, travel: 0, curve: "even" });
  } else {
    const k = strokeAt(p, want);
    const [from] = spanOf(p, k);
    const rest = want - from;
    if (rest < MIN_BEATS - EPS && k > 0) {
      strokes = strokes.slice(0, k);
      strokes[k - 1].beats += rest;
    } else {
      const s = strokes[k];
      const travel = s.travel * curveAt(s.curve, rest / s.beats);
      strokes = strokes.slice(0, k + 1);
      strokes[k] = { ...s, beats: rest, travel: clamp(travel, -MAX_SPEED * rest, MAX_SPEED * rest) };
    }
  }
  return { ...p, strokes, closed: tidy(p.closed, want) };
}

export function setCurve<P extends Shape>(p: P, k: number, curve: StrokeCurve): P {
  return { ...p, strokes: p.strokes.map((s, i) => (i === k ? { ...s, curve } : s)) };
}

/** The next curve for stroke `k`. */
export function cycleCurve<P extends Shape>(p: P, k: number): P {
  const s = p.strokes[k];
  if (!s) return p;
  return setCurve(p, k, CURVES[(CURVES.findIndex((c) => c.id === s.curve) + 1) % CURVES.length].id);
}

/** Spans within 0…`end`, in order, those that touch made one, none empty. */
function tidy(spans: [number, number][], end: number): [number, number][] {
  const out: [number, number][] = [];
  const list = spans.map(([a, b]): [number, number] => [clamp(a, 0, end), clamp(b, 0, end)]).filter(([a, b]) => b - a > EPS);
  for (const s of list.sort((x, y) => x[0] - y[0])) {
    const last = out[out.length - 1];
    if (last && s[0] <= last[1] + EPS) last[1] = Math.max(last[1], s[1]);
    else out.push(s);
  }
  return out;
}

/** The whole cells of the grid a drag from beat `a` to beat `b` goes over. */
export function cells(a: number, b: number, fine: boolean): [number, number] {
  const step = gridStep(fine);
  const from = Math.floor(Math.min(a, b) / step + EPS) * step;
  return [from, Math.max(from + step, Math.ceil(Math.max(a, b) / step - EPS) * step)];
}

/** The fader shut (or open) from `from` to `to`. Unchanged if that made more
 * cuts than there may be. */
export function setClosed<P extends Shape>(p: P, from: number, to: number, closed: boolean): P {
  const [a, b] = from <= to ? [from, to] : [to, from];
  const spans: [number, number][] = closed
    ? [...p.closed, [a, b]]
    : p.closed.flatMap(([x, y]): [number, number][] => [
        [x, Math.min(y, a)],
        [Math.max(x, b), y],
      ]);
  const next = tidy(spans, length(p));
  return next.length > MAX_CUTS ? p : { ...p, closed: next };
}

/** Stroke `k` is silent from end to end. */
export function strokeMuted(p: Shape, k: number): boolean {
  const [a, b] = spanOf(p, k);
  return b > a && p.closed.some(([x, y]) => x <= a + EPS && y >= b - EPS);
}

/** Stroke `k` silenced, or heard again. */
export function muteStroke<P extends Shape>(p: P, k: number): P {
  const [a, b] = spanOf(p, k);
  return b > a ? setClosed(p, a, b, !strokeMuted(p, k)) : p;
}

/** The parts heard: what `closed` leaves. */
export function openSpans(p: Shape): [number, number][] {
  const end = length(p);
  const out: [number, number][] = [];
  let at = 0;
  for (const [a, b] of tidy(p.closed, end)) {
    if (a > at) out.push([at, a]);
    at = b;
  }
  if (end > at) out.push([at, end]);
  return out;
}

/** Why the engine would not take the pattern, in the words of the backend;
 * null if it will. */
export function check(p: Shape): string | null {
  if (!p.strokes.length) return "В скретче нет ни одного движения";
  if (p.strokes.length > MAX_STROKES) return "Слишком много точек";
  const odd = "Движение в скретче — от 1/64 до 16 долей, не дальше 4 долей пластинки";
  for (const s of p.strokes) {
    if (!Number.isFinite(s.beats) || !Number.isFinite(s.travel) || s.beats < MIN_BEATS - EPS || Math.abs(s.travel) > MAX_TRAVEL + EPS) return odd;
    if (Math.abs(s.travel / s.beats) > MAX_SPEED + EPS) return "Слишком быстрое движение: не больше 8 долей пластинки за долю";
  }
  if (length(p) > MAX_BEATS + EPS) return "Скретч длиннее 16 долей";
  if (!p.closed.flat().every(Number.isFinite)) return odd;
  return tidy(p.closed, length(p)).length > MAX_CUTS ? "Слишком много точек" : null;
}

/** The farthest the record gets from where it was, beats of record. */
export const reachOf = (p: Shape) => nodes(p).reduce((m, n) => Math.max(m, Math.abs(n.travel)), 0);

const num = (v: number) => String(Math.round(v * 100) / 100);

/** The line of the movement: `sx` pixels a beat, `sy` a beat of record, up is
 * forward, 0 is where the record was. The curves are exact Béziers. */
export function svgPath(p: Shape, sx: number, sy: number): string {
  let d = "M0 0";
  const list = nodes(p);
  p.strokes.forEach((s, i) => {
    const x0 = list[i].beat * sx;
    const x1 = list[i + 1].beat * sx;
    const y0 = -list[i].travel * sy;
    const y1 = -list[i + 1].travel * sy;
    const end = `${num(x1)} ${num(y1)}`;
    if (s.curve === "even" || s.travel === 0) d += `L${end}`;
    else if (s.curve === "smooth") d += `C${num(x0 + (x1 - x0) / 3)} ${num(y0)} ${num(x0 + ((x1 - x0) * 2) / 3)} ${num(y1)} ${end}`;
    else d += `Q${num((x0 + x1) / 2)} ${num(s.curve === "early" ? y1 : y0)} ${end}`;
  });
  return d;
}

/** A pattern to start from. */
export const blank = (): Shape => ({
  strokes: [
    { beats: 0.5, travel: 0.5, curve: "smooth" },
    { beats: 0.5, travel: -0.5, curve: "smooth" },
  ],
  closed: [],
});

/** `base`, or "base 2", "base 3"… when it is taken; never longer than a name may be. */
export function freeName(base: string, taken: string[]): string {
  const stem = base.trim().replace(/ \d+$/, "") || "Мой";
  const used = new Set(taken.map((n) => n.toLowerCase()));
  for (let n = 1; ; n++) {
    const tail = n > 1 ? ` ${n}` : "";
    const name = stem.slice(0, NAME_MAX - tail.length).trimEnd() + tail;
    if (!used.has(name.toLowerCase())) return name;
  }
}

/** They sound the same. (A number may come back from the backend a hair off.) */
export function sameShape(a: Shape, b: Shape): boolean {
  const near = (x: number, y: number) => Math.abs(x - y) < EPS;
  return (
    a.strokes.length === b.strokes.length &&
    a.closed.length === b.closed.length &&
    a.strokes.every((s, i) => s.curve === b.strokes[i].curve && near(s.beats, b.strokes[i].beats) && near(s.travel, b.strokes[i].travel)) &&
    a.closed.every(([x, y], i) => near(x, b.closed[i][0]) && near(y, b.closed[i][1]))
  );
}

/** A pattern's name on a pad: the long built-in ones break in their middle, and
 * `long` asks for smaller letters. (No hyphen: there is no room for one.) */
export function padCaption(name: string): { text: string; long: boolean } {
  return { text: name.replace(/^(SCRIB|TRANS)(?=BLE|FORMER)/, "$1\u200b"), long: name.split(/\s+/).some((w) => w.length > 5) };
}

/** The same pattern as far as saving goes. */
export const samePattern = (a: Shape & { name: string }, b: Shape & { name: string }) => a.name.trim() === b.name.trim() && sameShape(a, b);

// ------------------------------------------- listening in the editor --

/** How long what the engine says may still be from before it was told, ms. */
const NEWS = 500;

/** What the editor has a deck play. */
export interface Listening {
  deck: number;
  /** When the deck was told to. */
  since: number;
  /** The run the engine named first. While another scratch plays, it names
   * that one until the new pattern has its beat, which at a slow tempo is
   * more than half a second. */
  first: number | null;
  /** It has said something since. */
  heard: boolean;
}

/** With `run` on the deck by the status of `at` ms: it plays, or is about to. False once
 * something else has ended it: a pad, a pause, another track. */
export function stillListening(l: Listening, run: number | null, at: number): boolean {
  if (at <= l.since) return true;
  const early = !l.heard || at - l.since <= NEWS;
  l.heard = true;
  if (run === TRY_RUN) l.first = TRY_RUN;
  else if (early) l.first ??= run;
  else return run != null && run === l.first;
  return true;
}

// ---------------------------------------------------------- the banks --

/** A file for a bank's pad: from the start, named after the track or the file. */
export function padFor(path: string, title: string | null | undefined, old: BankPad | null | undefined): BankPad {
  const stem = folderName(path).replace(/\.[^.]+$/, "");
  return { path, name: (title?.trim() || stem).slice(0, PAD_NAME_MAX), color: old?.color ?? null, at: { kind: "start" } };
}

/** The file from the start, its cue, a hot cue or a time. */
export function pointText(at: LoadPoint): string {
  switch (at.kind) {
    case "cue":
      return "Кью-точка";
    case "hot":
      return `Хот-кью ${at.index + 1}`;
    case "time":
      return formatTime(at.secs, true);
    default:
      return "Начало";
  }
}

// ------------------------------------------------- where the record is --

type Heads = Pick<DeckSnapshot, "position" | "rate" | "duration" | "playing" | "tempo" | "slipPosition"> & { scratch?: DeckSnapshot["scratch"] };

/** The track itself, `dt` seconds after the snapshot. */
export function trackAt(d: Heads, dt: number): number {
  return d.rate === 0 ? d.position : clamp(d.position + d.rate * dt, 0, d.duration);
}

/** A scratch runs in place of the track. */
const instead = (d: Heads) => (d.scratch && d.scratch.beat != null && !d.scratch.over ? d.scratch : null);

/** What is heard: the scratch when it runs in place of the track, else the track. */
export function headAt(d: Heads, dt: number): number {
  const s = instead(d);
  return s ? clamp(s.position + s.rate * dt, 0, d.duration) : trackAt(d, dt);
}

/** Where the track runs underneath a scratch, a slip action or a loop roll, if any. */
export function underAt(d: Heads, dt: number): number | null {
  if (instead(d)) return trackAt(d, dt);
  if (d.slipPosition == null) return null;
  return d.playing ? Math.min(d.duration, d.slipPosition + (1 + d.tempo) * dt) : d.slipPosition;
}
