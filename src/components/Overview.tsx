import { useRef } from "react";
import { api } from "../lib/api";
import { useCanvas } from "../lib/hooks";
import { DECK_COLORS, live, livePosition, liveSlipPosition, useStore } from "../lib/store";
import { drawBands, drawSections, hotCueColor, MIX_IN_COLOR, MIX_OUT_COLOR, MIX_SPAN_FILL } from "./waveDraw";
import { useMix } from "../lib/mixwatch";
import type { TrackStructure } from "../lib/types";

/** Whole-track waveform with playhead and cue markers; click or drag to seek. */
export function Overview({ deck }: { deck: number }) {
  const cache = useRef<{ wf: Uint8Array | null; st: TrackStructure | null; dur: number; w: number; h: number; img: HTMLCanvasElement | null }>({
    wf: null,
    st: null,
    dur: 0,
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

    // Render the static waveform (and the parts band under it) once per
    // track, structure and size.
    const c = cache.current;
    if (c.wf !== info.waveform || c.st !== info.structure || c.dur !== dur || c.w !== w || c.h !== h || !c.img) {
      const dpr = window.devicePixelRatio || 1;
      const img = document.createElement("canvas");
      img.width = Math.round(w * dpr);
      img.height = Math.round(h * dpr);
      const ictx = img.getContext("2d")!;
      ictx.scale(dpr, dpr);
      const bins = info.waveform.length / 4;
      drawBands(ictx, info.waveform, 0, w, 1, (x) => (x / w) * bins, h / 2, h / 2 - 2);
      if (info.structure) drawSections(ictx, info.structure.parts, (t) => (t / dur) * w, h - 3, 3, DECK_COLORS[deck], w);
      Object.assign(c, { wf: info.waveform, st: info.structure, dur, w, h, img });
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

    // The planned mix: its span on the deck mixed from, the entry on the
    // deck mixed into (only while the plan is for the track loaded).
    const mix = useMix.getState();
    const a = mix.advice;
    const path = info.meta?.path;
    if (a && mix.from === deck && a.from === path) {
      const x0 = xAt(a.outAt);
      ctx.fillStyle = MIX_SPAN_FILL;
      ctx.fillRect(x0, 0, Math.max(1, xAt(a.outAt + a.len) - x0), h);
      ctx.fillStyle = MIX_OUT_COLOR;
      ctx.fillRect(Math.round(x0), 0, 1, h);
    } else if (a && mix.to === deck && a.to === path && a.inAt != null) {
      const x = Math.round(xAt(a.inAt)) + 0.5;
      ctx.fillStyle = MIX_IN_COLOR;
      ctx.beginPath();
      ctx.moveTo(x - 5, h);
      ctx.lineTo(x + 5, h);
      ctx.lineTo(x, h - 7);
      ctx.fill();
    }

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
