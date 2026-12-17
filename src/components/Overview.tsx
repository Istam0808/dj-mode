import { useRef } from "react";
import { api } from "../lib/api";
import { useCanvas } from "../lib/hooks";
import { DECK_COLORS, live, livePosition, liveSlipPosition, useStore } from "../lib/store";
import { drawBands, hotCueColor } from "./waveDraw";

/** Whole-track waveform with playhead and cue markers; click or drag to seek. */
export function Overview({ deck }: { deck: number }) {
  const cache = useRef<{ wf: Uint8Array | null; w: number; h: number; img: HTMLCanvasElement | null }>({
    wf: null,
    w: 0,
    h: 0,
    img: null,
  });
  const el = useRef<HTMLDivElement>(null);

  const ref = useCanvas((ctx, w, h, now) => {
    const info = useStore.getState().decks[deck];
    const snap = live.status?.decks[deck];
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = "#0c0f15";
    ctx.fillRect(0, 0, w, h);
    if (!info.waveform || !snap?.loaded || snap.trackId !== info.trackId) return;
    const dur = snap.duration || info.duration;
    if (dur <= 0) return;

    // Render the static waveform once per track and size.
    const c = cache.current;
    if (c.wf !== info.waveform || c.w !== w || c.h !== h || !c.img) {
      const dpr = window.devicePixelRatio || 1;
      const img = document.createElement("canvas");
      img.width = Math.round(w * dpr);
      img.height = Math.round(h * dpr);
      const ictx = img.getContext("2d")!;
      ictx.scale(dpr, dpr);
      const bins = info.waveform.length / 4;
      drawBands(ictx, info.waveform, 0, w, 1, (x) => (x / w) * bins, h / 2, h / 2 - 2);
      Object.assign(c, { wf: info.waveform, w, h, img });
    }
    ctx.drawImage(c.img!, 0, 0, w, h);

    const xAt = (t: number) => (t / dur) * w;
    const pos = livePosition(deck, now);
    ctx.fillStyle = "rgba(12,15,21,0.55)";
    ctx.fillRect(0, 0, xAt(pos), h);

    if (snap.loop) {
      ctx.fillStyle = snap.loop.active ? "rgba(62,224,143,0.35)" : "rgba(255,255,255,0.15)";
      const a = xAt(snap.loop.start);
      ctx.fillRect(a, 0, Math.max(2, xAt(snap.loop.end) - a), h);
    }

    ctx.fillStyle = "#fff";
    ctx.fillRect(Math.round(xAt(snap.cue)), 0, 1, h);
    snap.hotCues.forEach((t, i) => {
      if (t == null) return;
      ctx.fillStyle = hotCueColor(info.hotLabels, i);
      ctx.fillRect(Math.round(xAt(t)) - 1, 0, 3, 6);
    });

    // Last 30 s: red edge warning.
    if (snap.playing && dur - pos < 30) {
      const blink = Math.floor(now / 400) % 2 === 0;
      if (blink) {
        ctx.strokeStyle = "#ff4d5e";
        ctx.lineWidth = 2;
        ctx.strokeRect(1, 1, w - 2, h - 2);
      }
    }

    const ghost = liveSlipPosition(deck, now);
    if (ghost != null) {
      ctx.fillStyle = "rgba(255,255,255,0.7)";
      const x = Math.round(xAt(ghost));
      for (let y = 0; y < h; y += 4) ctx.fillRect(x, y, 1, 2);
    }

    ctx.fillStyle = DECK_COLORS[deck];
    ctx.fillRect(Math.round(xAt(pos)) - 1, 0, 2, h);
  });

  const seek = (clientX: number) => {
    const box = el.current?.getBoundingClientRect();
    const snap = live.status?.decks[deck];
    if (!box || !snap?.loaded) return;
    const f = Math.max(0, Math.min(1, (clientX - box.left) / box.width));
    api.deck(deck, { type: "seek", value: f * snap.duration });
  };

  return (
    <div
      ref={el}
      className="overview"
      onPointerDown={(e) => {
        (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        seek(e.clientX);
      }}
      onPointerMove={(e) => {
        if (e.buttons & 1) seek(e.clientX);
      }}
    >
      <canvas ref={ref} />
    </div>
  );
}
