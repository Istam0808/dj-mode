import { useRef } from "react";
import { useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";

interface Props {
  /** Returns the latest linear peak (0…1+), or null if nothing new. */
  read(): [number, number] | number | null;
  stereo?: boolean;
  className?: string;
}

const SEGMENTS = 18;
const MIN_DB = -42;

function toLevel(peak: number) {
  if (peak <= 0) return 0;
  const db = 20 * Math.log10(peak);
  return Math.max(0, Math.min(1, (db - MIN_DB) / -MIN_DB));
}

export function VuMeter({ read, stereo = false, className = "" }: Props) {
  const levels = useRef([0, 0]);
  const holds = useRef([0, 0]);
  const last = useRef(0);

  const ref = useCanvas((ctx, w, h, now) => {
    const dt = last.current ? (now - last.current) / 1000 : 0;
    last.current = now;
    const v = read();
    const peaks = v == null ? [0, 0] : typeof v === "number" ? [v, v] : v;
    const n = stereo ? 2 : 1;
    ctx.clearRect(0, 0, w, h);
    const gap = 1.5;
    const colW = (w - (n - 1) * 2) / n;
    const segH = (h - (SEGMENTS - 1) * gap) / SEGMENTS;
    for (let c = 0; c < n; c++) {
      const target = toLevel(stereo ? peaks[c] : Math.max(peaks[0], peaks[1]));
      // Fast attack, ~1.5 s fall from full scale.
      levels.current[c] = Math.max(target, levels.current[c] - dt * 0.7);
      holds.current[c] = Math.max(levels.current[c], holds.current[c] - dt * 0.25);
      const lit = Math.round(levels.current[c] * SEGMENTS);
      const hold = Math.min(SEGMENTS - 1, Math.round(holds.current[c] * SEGMENTS) - 1);
      const x = c * (colW + 2);
      for (let i = 0; i < SEGMENTS; i++) {
        const y = h - (i + 1) * segH - i * gap;
        const on = i < lit || i === hold;
        const color = i >= SEGMENTS - 2 ? pal.red : i >= SEGMENTS - 5 ? pal.yellow : pal.green;
        ctx.fillStyle = on ? color : pal.inkA[6];
        ctx.fillRect(x, y, colW, segH);
      }
    }
  });

  return <canvas ref={ref} className={`vu ${className}`} />;
}
