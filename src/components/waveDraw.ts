// Waveform drawing shared by the scrolling view and the track overview.
// Data: [low, mid, high, peak] bytes per bin.

import { pal } from "../lib/palette.ts";
import type { CueLabel, TrackStructure } from "../lib/types.ts";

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
