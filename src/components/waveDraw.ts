// Waveform drawing shared by the scrolling view and the track overview.
// Data: [low, mid, high, peak] bytes per bin.

export const BAND_COLORS = ["#4f6bff", "#ff9a3c", "#eaf2ff"];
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
    ctx.fillStyle = BAND_COLORS[b];
    ctx.globalAlpha = alpha * (b === 2 ? 0.9 : 1);
    ctx.fill(paths[b]);
  }
  ctx.globalAlpha = 1;
}
