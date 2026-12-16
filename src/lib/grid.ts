// Beat grid editing: pure functions, no imports, so they can be tested with
// plain `node --test`.

/** Constant-tempo grid: beat n sits at firstBeat + n·60/bpm seconds; beat 0
 *  (and every 4th from it) opens a bar. */
export interface Grid {
  bpm: number;
  firstBeat: number;
}

export const BPM_MIN = 30;
export const BPM_MAX = 300;
export const BEATS_PER_BAR = 4;

export const validBpm = (bpm: number) => Number.isFinite(bpm) && bpm >= BPM_MIN && bpm <= BPM_MAX;

/** Same grid with firstBeat moved into the first bar, so it stays small. */
export function normalize(g: Grid): Grid {
  const bar = (60 / g.bpm) * BEATS_PER_BAR;
  let f = g.firstBeat % bar;
  if (f < 0) f += bar;
  if (bar - f < 1e-9) f = 0;
  return { bpm: g.bpm, firstBeat: f };
}

/** A new tempo. The beat nearest `anchor` (seconds) stays where it is and
 *  keeps its place in the bar, so the part you are listening to stays on
 *  the grid. */
export function withBpm(g: Grid, bpm: number, anchor: number): Grid {
  const len = 60 / g.bpm;
  const n = Math.round((anchor - g.firstBeat) / len);
  const at = g.firstBeat + n * len;
  return normalize({ bpm, firstBeat: at - (n * 60) / bpm });
}

/** Half or double tempo, keeping the bars where they are. */
export const scaleBpm = (g: Grid, factor: number): Grid => withBpm(g, g.bpm * factor, g.firstBeat);

/** Slide the whole grid by `secs`. */
export const shiftGrid = (g: Grid, secs: number): Grid => normalize({ bpm: g.bpm, firstBeat: g.firstBeat + secs });

/** Move which beat opens the bar by `beats`, leaving the beats in place. */
export const shiftDownbeat = (g: Grid, beats: number): Grid => shiftGrid(g, (beats * 60) / g.bpm);

/** Make the bar start at `t` seconds, keeping the tempo. */
export const downbeatAt = (g: Grid, t: number): Grid => normalize({ bpm: g.bpm, firstBeat: t });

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
