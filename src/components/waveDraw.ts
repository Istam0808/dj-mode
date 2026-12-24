// Waveform drawing shared by the scrolling view and the track overview.
// Data: [low, mid, high, peak] bytes per bin.

import { pal } from "../lib/palette.ts";
import type { CueLabel, TrackStructure } from "../lib/types.ts";
import { parseLrc, type LrcLine } from "../video/lrc.ts";

/** Text on a colour the user or the data chose: the same in every theme,
 * as those colours are. */
export const ON_DATA = "#0a0c10";
export const HOT_CUE_COLORS = [
  "#ff4d5e",
  "#ff9f2e",
  "#ffd23d",
  "#3ee08f",
  "#35c8ff",
  "#6f7bff",
  "#b06bff",
  "#ff5bd1",
];

/** A hot cue's colour: its own, or its pad's. */
export const hotCueColor = (labels: CueLabel[] | undefined, i: number) => labels?.[i]?.color || HOT_CUE_COLORS[i % HOT_CUE_COLORS.length];

/** A hot cue's name ("" when it has none). */
export const hotCueName = (labels: CueLabel[] | undefined, i: number) => labels?.[i]?.name ?? "";

/** A hot cue on the overview: a tick at the top edge. Its colour is made for
 * a dark ground and pale on a light one: there it gets an edge of ink. */
export function drawTick(ctx: CanvasRenderingContext2D, x: number, color: string) {
  const left = Math.round(x) - 1;
  if (pal.light) {
    ctx.fillStyle = pal.ink;
    ctx.fillRect(left - 1, 0, 5, 7);
  }
  ctx.fillStyle = color;
  ctx.fillRect(left, 0, 3, 6);
}

/** `text` cut with "…" to fit `max` pixels in the context's font. */
export function fitText(ctx: CanvasRenderingContext2D, text: string, max: number): string {
  if (ctx.measureText(text).width <= max) return text;
  let s = text;
  while (s.length > 1 && ctx.measureText(`${s}…`).width > max) s = s.slice(0, -1);
  return `${s.trimEnd()}…`;
}

/**
 * Draw bins [`bin(x)`, `bin(x + step)`) for every column x in [x0, x1),
 * as three layered bands mirrored around `mid`.
 */
export function drawBands(
  ctx: CanvasRenderingContext2D,
  data: Uint8Array,
  x0: number,
  x1: number,
  step: number,
  binAt: (x: number) => number,
  mid: number,
  halfH: number,
  alpha = 1,
) {
  const bins = data.length >> 2;
  const paths = [new Path2D(), new Path2D(), new Path2D()];
  for (let x = x0; x < x1; x += step) {
    let i0 = Math.floor(binAt(x));
    let i1 = Math.floor(binAt(x + step));
    if (i1 <= i0) i1 = i0 + 1;
    if (i1 <= 0 || i0 >= bins) continue;
    i0 = Math.max(0, i0);
    i1 = Math.min(bins, i1);
    let lo = 0;
    let mi = 0;
    let hi = 0;
    for (let i = i0; i < i1; i++) {
      const k = i << 2;
      if (data[k] > lo) lo = data[k];
      if (data[k + 1] > mi) mi = data[k + 1];
      if (data[k + 2] > hi) hi = data[k + 2];
    }
    const vals = [lo, mi, hi];
    for (let b = 0; b < 3; b++) {
      // A gentle curve keeps quiet detail visible.
      const v = Math.pow(vals[b] / 255, 0.8) * halfH;
      if (v > 0.4) paths[b].rect(x, mid - v, step, v * 2);
    }
  }
  ctx.globalAlpha = alpha;
  for (let b = 0; b < 3; b++) {
    ctx.fillStyle = pal.bands[b];
    ctx.globalAlpha = alpha * (b === 2 ? 0.9 : 1);
    ctx.fill(paths[b]);
  }
  ctx.globalAlpha = 1;
}

/** The loudest bytes of every column: `put(x, tops)` with one per lane, for
 * the columns the track has. `lanes`: bytes a bin. */
function eachColumn(data: Uint8Array, lanes: number, x0: number, x1: number, step: number, binAt: (x: number) => number, put: (x: number, tops: number[]) => void) {
  const bins = Math.floor(data.length / lanes);
  const tops = Array<number>(lanes).fill(0);
  for (let x = x0; x < x1; x += step) {
    const from = Math.floor(binAt(x));
    const to = Math.max(from + 1, Math.floor(binAt(x + step)));
    if (to <= 0 || from >= bins) continue;
    const start = Math.max(0, from) * lanes;
    const end = Math.min(bins, to) * lanes;
    for (let lane = 0; lane < lanes; lane++) {
      let top = 0;
      for (let k = start + lane; k < end; k += lanes) if (data[k] > top) top = data[k];
      tops[lane] = top;
    }
    put(x, tops);
  }
}

/** How tall a level is drawn, by its byte: the curve of drawBands. */
const TALL = Array.from({ length: 256 }, (_, byte) => Math.pow(byte / 255, 0.8));

const mirrored = (path: Path2D, x: number, mid: number, v: number, step: number) => {
  if (v > 0.4) path.rect(x, mid - v, step, v * 2);
};

/** A whole track in one colour: its outline faint, the low band (the kicks)
 * strong. For decks drawn over each other. */
export function drawDeckShape(
  ctx: CanvasRenderingContext2D,
  data: Uint8Array,
  x0: number,
  x1: number,
  step: number,
  binAt: (x: number) => number,
  mid: number,
  halfH: number,
  color: string,
  alpha = 1,
) {
  const outline = new Path2D();
  const low = new Path2D();
  eachColumn(data, 4, x0, x1, step, binAt, (x, tops) => {
    mirrored(outline, x, mid, TALL[tops[3]] * halfH, step);
    mirrored(low, x, mid, TALL[tops[0]] * halfH, step);
  });
  ctx.fillStyle = color;
  ctx.globalAlpha = alpha * 0.35;
  ctx.fill(outline);
  ctx.globalAlpha = alpha * 0.85;
  ctx.fill(low);
  ctx.globalAlpha = 1;
}

/** Bytes a bin of a deck's stems: vocal, melody, bass, kick, hihat. */
const STEMS = 5;
const KICK = 3;
/** Below this a part counts as muted. */
const MUTED = 0.05;

/** The stems of a track by their levels: `muted` draws the parts that are
 * off, at full height; `heard` the rest by their levels, the kick solid. Two
 * calls: decks drawn over each other add up only what is heard. */
export function drawStemShape(
  ctx: CanvasRenderingContext2D,
  data: Uint8Array,
  gains: readonly number[],
  x0: number,
  x1: number,
  step: number,
  binAt: (x: number) => number,
  mid: number,
  halfH: number,
  layer: "muted" | "heard",
  color: string,
  alpha = 1,
) {
  const muted = layer === "muted";
  // How much of each part's height this layer shows; 0: not one of its.
  const share = Array.from({ length: STEMS }, (_, k) => {
    const gain = gains[k] ?? 1;
    return gain < MUTED === muted ? (muted ? 1 : Math.min(1, gain)) : 0;
  });
  if (!share.some(Boolean)) return;
  const parts = new Path2D();
  const kick = new Path2D();
  eachColumn(data, STEMS, x0, x1, step, binAt, (x, tops) => {
    // Round one middle the tallest part covers the others.
    let most = 0;
    for (let k = 0; k < STEMS; k++) {
      const v = TALL[tops[k]] * share[k];
      if (k === KICK && !muted) mirrored(kick, x, mid, v * halfH, step);
      else if (v > most) most = v;
    }
    mirrored(parts, x, mid, most * halfH, step);
  });
  ctx.fillStyle = color;
  ctx.globalAlpha = alpha * (muted ? 0.5 : 0.4);
  ctx.fill(parts);
  if (!muted) {
    ctx.globalAlpha = alpha;
    ctx.fill(kick);
  }
  ctx.globalAlpha = 1;
}

/** The lines of a song with something in them: an empty one only says when
 * the one before it ends. */
export const songLines = (lrc: string): LrcLine[] => parseLrc(lrc).filter((l) => l.text);

const LYRICS_FONT = '600 11px Inter, "Segoe UI", system-ui, sans-serif';
const LYRICS_H = 13;

/**
 * The words where they are sung, each line on a tab of the ground: the
 * current one in `color`, no nearer than `left` to the edge until the next
 * one pushes it off. `fits` keeps the lines cut to their room (measuring
 * takes long); empty it when the words change.
 */
export function drawLyrics(
  ctx: CanvasRenderingContext2D,
  lines: LrcLine[],
  xAt: (t: number) => number,
  pos: number,
  y: number,
  w: number,
  color: string,
  fits: Map<string, Label>,
  left = 2,
) {
  // The first line that has not gone off the left edge.
  let i = 0;
  for (let hi = lines.length; i < hi; ) {
    const m = (i + hi) >> 1;
    if (xAt(lines[m].end) > 0) hi = m;
    else i = m + 1;
  }
  ctx.font = LYRICS_FONT;
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  if (fits.size > 2000) fits.clear();
  for (; i < lines.length; i++) {
    const line = lines[i];
    const x = xAt(line.t);
    if (x > w) return;
    const next = i + 1 < lines.length ? xAt(lines[i + 1].t) : Infinity;
    const room = Math.min(next - x - 4, w);
    if (room < 24) continue;
    const cells = room >> 3;
    const key = `${i}:${cells}`;
    let l = fits.get(key);
    if (!l) {
      const text = fitText(ctx, line.text, cells * 8 - 8);
      fits.set(key, (l = { text, w: ctx.measureText(text).width + 8 }));
    }
    const now = line.t <= pos && pos < line.end;
    const at = now ? Math.max(x, Math.min(left, next - 4 - l.w)) : x;
    if (at + l.w < 0) continue;
    ctx.fillStyle = pal.waveBgA[75];
    ctx.fillRect(at, y, l.w, LYRICS_H);
    ctx.fillStyle = now ? color : pal.inkA[85];
    ctx.fillText(l.text, at + 4, y + LYRICS_H / 2 + 0.5);
  }
}

/**
 * A track's parts as a band `bh` px tall at `y`: intro and outro grey, a
 * break violet, the main part faint and a drop strong in the deck colour.
 */
export function drawSections(
  ctx: CanvasRenderingContext2D,
  parts: TrackStructure["parts"],
  xAt: (t: number) => number,
  y: number,
  bh: number,
  deckColor: string,
  w: number,
) {
  for (let i = 0; i < parts.length; i++) {
    const p = parts[i];
    const a = Math.max(0, Math.round(xAt(p.from)));
    const b = Math.min(w, Math.round(xAt(p.to)));
    if (b <= a) continue;
    ctx.globalAlpha = p.part === "main" ? 0.35 : p.part === "drop" ? 0.85 : 1;
    ctx.fillStyle = p.part === "intro" || p.part === "outro" ? pal.partGrey : p.part === "break" ? pal.partBreak : deckColor;
    // A pixel's gap keeps two parts of one colour apart.
    ctx.fillRect(a, y, Math.max(1, b - a - 1), bh);
  }
  ctx.globalAlpha = 1;
}

/** A text and its width in FLAG_FONT, measured once (-1 until then). */
export interface Label {
  text: string;
  w: number;
}

export const label = (text: string): Label => ({ text, w: -1 });

export const FLAG_FONT = "700 10px Inter, \"Segoe UI\", system-ui, sans-serif";

/**
 * A flag on the top edge at `x` with a line down from it: a filled tab
 * with text of the ground (`solid`) or a tab of the ground with coloured text. Near the
 * right edge it hangs to the left of its line, so it shows once the line does.
 */
export function drawFlag(ctx: CanvasRenderingContext2D, l: Label, x: number, color: string, w: number, h: number, solid: boolean) {
  ctx.font = FLAG_FONT;
  if (l.w < 0) l.w = ctx.measureText(l.text).width + 8;
  if (x > w || x + l.w < 0) return;
  const fx = x + l.w > w ? x - l.w + 1 : x;
  ctx.fillStyle = color;
  ctx.globalAlpha = 0.75;
  ctx.fillRect(Math.round(x), 0, 1, h);
  ctx.globalAlpha = 1;
  ctx.fillStyle = solid ? color : pal.waveBgA[85];
  ctx.fillRect(fx, 0, l.w, 14);
  ctx.fillStyle = solid ? pal.waveBg : color;
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.fillText(l.text, fx + 4, 7.5);
}
