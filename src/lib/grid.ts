// Beat grid editing: pure functions, no imports, so they can be tested with
// plain `node --test`.

/** A beat pinned to a time: [beat number, seconds]. */
export type Pin = [number, number];

/** Constant-tempo grid: beat n sits at firstBeat + n·60/bpm seconds; beat 0
 *  (and every 4th from it) opens a bar.
 *
 *  With two or more anchors it floats, for tracks played live: between two
 *  anchors the beats are spread evenly, before the first and after the last
 *  they go on at `bpm`, and firstBeat is where beat 0 falls. Same rules as
 *  the engine's grid. */
export interface Grid {
  bpm: number;
  firstBeat: number;
  anchors?: Pin[];
}

export const BPM_MIN = 30;
export const BPM_MAX = 300;
export const BEATS_PER_BAR = 4;
/** Most anchors a grid holds (the engine keeps no more). */
export const MAX_ANCHORS = 32;

export const validBpm = (bpm: number) => Number.isFinite(bpm) && bpm >= BPM_MIN && bpm <= BPM_MAX;

const pinsOf = (g: Grid): Pin[] => (g.anchors && g.anchors.length >= 2 ? g.anchors : []);

export const isFloating = (g: Grid) => pinsOf(g).length > 0;

/** Last pin at or before `x` (`i` 0: by beat, 1: by time), or -1. */
function pinBefore(p: Pin[], x: number, i: 0 | 1) {
  let k = -1;
  while (k + 1 < p.length && p[k + 1][i] <= x) k++;
  return k;
}

/** Fractional beat number at `t` seconds. */
export function beatAt(g: Grid, t: number): number {
  const p = pinsOf(g);
  const len = 60 / g.bpm;
  if (!p.length) return (t - g.firstBeat) / len;
  const k = pinBefore(p, t, 1);
  if (k < 0) return p[0][0] + (t - p[0][1]) / len;
  if (k === p.length - 1) return p[k][0] + (t - p[k][1]) / len;
  return p[k][0] + ((t - p[k][1]) * (p[k + 1][0] - p[k][0])) / (p[k + 1][1] - p[k][1]);
}

/** Seconds of fractional beat number `beat`. */
export function timeOf(g: Grid, beat: number): number {
  const p = pinsOf(g);
  const len = 60 / g.bpm;
  if (!p.length) return g.firstBeat + beat * len;
  const k = pinBefore(p, beat, 0);
  if (k < 0) return p[0][1] + (beat - p[0][0]) * len;
  if (k === p.length - 1) return p[k][1] + (beat - p[k][0]) * len;
  return p[k][1] + ((beat - p[k][0]) * (p[k + 1][1] - p[k][1])) / (p[k + 1][0] - p[k][0]);
}

const segmentBpm = (a: Pin, b: Pin) => ((b[0] - a[0]) / (b[1] - a[1])) * 60;

/** Tempo at `t` seconds. */
export function bpmAt(g: Grid, t: number): number {
  const p = pinsOf(g);
  const k = pinBefore(p, t, 1);
  return k >= 0 && k + 1 < p.length ? segmentBpm(p[k], p[k + 1]) : g.bpm;
}

/** Slowest and fastest tempo anywhere on the grid. */
export function tempoRange(g: Grid): [number, number] {
  const p = pinsOf(g);
  let lo = g.bpm;
  let hi = g.bpm;
  for (let i = 1; i < p.length; i++) {
    const b = segmentBpm(p[i - 1], p[i]);
    lo = Math.min(lo, b);
    hi = Math.max(hi, b);
  }
  return [lo, hi];
}

/** Anchors in order of beat and of time, few enough, every tempo usable. */
export function validGrid(g: Grid): boolean {
  const p = g.anchors ?? [];
  if (p.length > MAX_ANCHORS || !Number.isFinite(g.firstBeat)) return false;
  for (let i = 0; i < p.length; i++) {
    if (!p[i].every(Number.isFinite)) return false;
    if (i > 0 && !(p[i][0] > p[i - 1][0] && p[i][1] > p[i - 1][1])) return false;
  }
  const [lo, hi] = tempoRange(g);
  return validBpm(lo) && validBpm(hi);
}

/** A floating grid through `pins` (a constant one through a single pin). */
function floating(bpm: number, pins: Pin[]): Grid {
  const p = [...pins].sort((a, b) => a[0] - b[0]);
  if (p.length === 1) return normalize({ bpm, firstBeat: p[0][1] - (p[0][0] * 60) / bpm });
  const g: Grid = { bpm, firstBeat: 0, anchors: p };
  return { ...g, firstBeat: timeOf(g, 0) };
}

/** Pin the beat nearest `t` (seconds) to `t`. The other anchors stay, so
 *  the beats between the neighbours stretch or squeeze to fit; on a
 *  constant grid beat 0 is held where it is. A message instead if that
 *  cannot be done. */
export function addAnchor(g: Grid, t: number): Grid | string {
  const n = Math.round(beatAt(g, t));
  const base: Pin[] = isFloating(g) ? pinsOf(g) : [[0, g.firstBeat]];
  const pins = base
    .filter((p) => p[0] !== n)
    .concat([[n, t]])
    .sort((a, b) => a[0] - b[0]);
  if (pins.length > MAX_ANCHORS) return `Не больше ${MAX_ANCHORS} якорей`;
  if (pins.some((p, i) => i > 0 && p[1] <= pins[i - 1][1])) return "Якорь заходит за соседний: поставьте плейхед ближе к своей доле";
  const h = floating(g.bpm, pins);
  return validGrid(h) ? h : `Темп между якорями вышел бы за ${BPM_MIN}–${BPM_MAX} BPM`;
}

/** Drop the anchor nearest `t`. With one left the grid is constant again,
 *  through it. */
export function removeAnchor(g: Grid, t: number): Grid | null {
  const p = pinsOf(g);
  if (!p.length) return null;
  let k = 0;
  p.forEach((a, i) => {
    if (Math.abs(a[1] - t) < Math.abs(p[k][1] - t)) k = i;
  });
  return floating(
    g.bpm,
    p.filter((_, i) => i !== k),
  );
}

/** Back to a constant grid at `bpm`, keeping the beat nearest `t` in place. */
export function clearAnchors(g: Grid, t: number): Grid {
  const n = Math.round(beatAt(g, t));
  return normalize({ bpm: g.bpm, firstBeat: timeOf(g, n) - (n * 60) / g.bpm });
}

/** Same grid with firstBeat moved into the first bar, so it stays small. */
export function normalize(g: Grid): Grid {
  if (isFloating(g)) return { bpm: g.bpm, firstBeat: timeOf(g, 0), anchors: g.anchors };
  const bar = (60 / g.bpm) * BEATS_PER_BAR;
  let f = g.firstBeat % bar;
  if (f < 0) f += bar;
  if (bar - f < 1e-9) f = 0;
  return { bpm: g.bpm, firstBeat: f };
}

/** A new tempo. The beat nearest `anchor` (seconds) stays where it is and
 *  keeps its place in the bar, so the part you are listening to stays on
 *  the grid. On a floating grid: the tempo before and after its anchors. */
export function withBpm(g: Grid, bpm: number, anchor: number): Grid {
  if (isFloating(g)) return floating(bpm, pinsOf(g));
  const len = 60 / g.bpm;
  const n = Math.round((anchor - g.firstBeat) / len);
  const at = g.firstBeat + n * len;
  return normalize({ bpm, firstBeat: at - (n * 60) / bpm });
}

/** Half or double tempo, keeping the bars where they are. */
export const scaleBpm = (g: Grid, factor: number): Grid =>
  isFloating(g)
    ? floating(
        g.bpm * factor,
        pinsOf(g).map(([b, t]) => [b * factor, t]),
      )
    : withBpm(g, g.bpm * factor, g.firstBeat);

/** Slide the whole grid by `secs`. */
export const shiftGrid = (g: Grid, secs: number): Grid =>
  isFloating(g)
    ? floating(
        g.bpm,
        pinsOf(g).map(([b, t]) => [b, t + secs]),
      )
    : normalize({ bpm: g.bpm, firstBeat: g.firstBeat + secs });

/** Move which beat opens the bar by `beats`, leaving the beats in place. */
export const shiftDownbeat = (g: Grid, beats: number): Grid =>
  isFloating(g)
    ? floating(
        g.bpm,
        pinsOf(g).map(([b, t]) => [b - beats, t]),
      )
    : shiftGrid(g, (beats * 60) / g.bpm);

/** Make the bar start at `t` seconds, keeping the tempo. On a floating grid
 *  the beats stay (the anchors hold them): the one nearest `t` opens a bar. */
export function downbeatAt(g: Grid, t: number): Grid {
  if (!isFloating(g)) return normalize({ bpm: g.bpm, firstBeat: t });
  const n = Math.round(beatAt(g, t));
  return shiftDownbeat(g, ((n % BEATS_PER_BAR) + BEATS_PER_BAR) % BEATS_PER_BAR);
}

/** Tempo from taps. Times are seconds on one clock: track position while
 *  the deck plays (so the pitch fader does not matter), or wall time. */
export class Tapper {
  private times: number[] = [];
  private clock = "";

  /** Taps further apart than this start over. */
  static readonly GAP = 2;
  static readonly KEEP = 16;
  static readonly MIN_TAPS = 4;

  get count() {
    return this.times.length;
  }

  reset() {
    this.times = [];
  }

  /** Record a tap; returns the tempo once there are enough taps. */
  tap(t: number, clock: string): { bpm: number; first: number } | null {
    const last = this.times[this.times.length - 1];
    if (clock !== this.clock || last === undefined || t <= last || t - last > Tapper.GAP) {
      this.times = [];
      this.clock = clock;
    }
    this.times.push(t);
    if (this.times.length > Tapper.KEEP) this.times.shift();
    if (this.times.length < Tapper.MIN_TAPS) return null;
    // Least-squares line through (i, t_i): the slope is the beat length.
    const n = this.times.length;
    const mi = (n - 1) / 2;
    const mt = this.times.reduce((a, b) => a + b, 0) / n;
    let num = 0;
    let den = 0;
    this.times.forEach((ti, i) => {
      num += (i - mi) * (ti - mt);
      den += (i - mi) ** 2;
    });
    const len = num / den;
    const bpm = 60 / len;
    if (!validBpm(bpm)) return null;
    // Where the line puts the latest tap: a beat, with less jitter than the tap.
    return { bpm, first: mt + (n - 1 - mi) * len };
  }
}
