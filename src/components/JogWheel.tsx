import { useRef } from "react";
import { api } from "../lib/api";
import { useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";
import { DECK_NAMES, live, livePosition, useStore } from "../lib/store";

/** 33⅓ rpm: one platter turn is 1.8 s of audio. */
const SECS_PER_TURN = 1.8;
const FONT = '600 13px "Inter", "Segoe UI", system-ui, sans-serif';

/**
 * Virtual platter. In vinyl mode, grabbing the centre scratches; the outer
 * ring (or the whole platter in CD mode) nudges the tempo while turned.
 */
export function JogWheel({ deck }: { deck: number }) {
  const touch = useRef<{ mode: "scratch" | "nudge"; angle: number; time: number } | null>(null);
  const nudgeTimer = useRef(0);
  const box = useRef<HTMLDivElement>(null);

  const ref = useCanvas((ctx, w, h, now) => {
    const snap = live.status?.decks[deck];
    const color = pal.deck[deck];
    const s = Math.min(w, h);
    const cx = w / 2;
    const cy = h / 2;
    const R = s / 2 - 2;
    ctx.clearRect(0, 0, w, h);

    // Outer ring with track progress.
    ctx.beginPath();
    ctx.arc(cx, cy, R - 3, 0, Math.PI * 2);
    ctx.strokeStyle = pal.inkA[8];
    ctx.lineWidth = 6;
    ctx.stroke();
    if (snap?.loaded && snap.duration > 0) {
      const pos = livePosition(deck, now);
      const f = pos / snap.duration;
      ctx.beginPath();
      ctx.arc(cx, cy, R - 3, -Math.PI / 2, -Math.PI / 2 + f * Math.PI * 2);
      ctx.strokeStyle = snap.duration - pos < 30 && snap.playing ? pal.red : color;
      ctx.stroke();
    }

    // Platter.
    const pr = R - 12;
    const grad = ctx.createRadialGradient(cx, cy - pr * 0.3, pr * 0.1, cx, cy, pr);
    grad.addColorStop(0, pal.jog1);
    grad.addColorStop(1, pal.jog2);
    ctx.beginPath();
    ctx.arc(cx, cy, pr, 0, Math.PI * 2);
    ctx.fillStyle = grad;
    ctx.fill();
    ctx.strokeStyle = pal.ink;
    ctx.globalAlpha = 0.025;
    ctx.lineWidth = 1;
    for (let r = pr * 0.45; r < pr - 4; r += 5) {
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.globalAlpha = 1;

    // Spinning marker.
    const pos = snap?.loaded ? livePosition(deck, now) : 0;
    const a = (pos / SECS_PER_TURN) * Math.PI * 2 - Math.PI / 2;
    ctx.beginPath();
    ctx.moveTo(cx + Math.cos(a) * pr * 0.42, cy + Math.sin(a) * pr * 0.42);
    ctx.lineTo(cx + Math.cos(a) * (pr - 4), cy + Math.sin(a) * (pr - 4));
    ctx.strokeStyle = color;
    ctx.lineWidth = 3;
    ctx.lineCap = "round";
    ctx.stroke();

    // Label.
    ctx.beginPath();
    ctx.arc(cx, cy, pr * 0.36, 0, Math.PI * 2);
    ctx.fillStyle = touch.current?.mode === "scratch" ? color : pal.jogLabel;
    ctx.fill();
    ctx.strokeStyle = color;
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.fillStyle = touch.current?.mode === "scratch" ? pal.jogLabel : color;
    ctx.font = FONT;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText(DECK_NAMES[deck], cx, cy);
  });

  const angleOf = (e: { clientX: number; clientY: number }) => {
    const b = box.current!.getBoundingClientRect();
    return Math.atan2(e.clientY - (b.top + b.height / 2), e.clientX - (b.left + b.width / 2));
  };

  const endNudge = () => {
    window.clearTimeout(nudgeTimer.current);
    api.deck(deck, { type: "setBend", value: 0 });
  };

  return (
    <div
      ref={box}
      className="jog"
      onPointerDown={(e) => {
        if (e.button !== 0 || !live.status?.decks[deck]?.loaded) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        const b = box.current!.getBoundingClientRect();
        const r = Math.hypot(e.clientX - (b.left + b.width / 2), e.clientY - (b.top + b.height / 2));
        const inner = r < Math.min(b.width, b.height) * 0.42;
        const vinyl = useStore.getState().deckUi[deck].vinyl;
        const mode = vinyl && inner ? "scratch" : "nudge";
        touch.current = { mode, angle: angleOf(e), time: performance.now() };
        if (mode === "scratch") api.deck(deck, { type: "scratchTouch", value: true });
      }}
      onPointerMove={(e) => {
        const t = touch.current;
        if (!t) return;
        const a = angleOf(e);
        let d = a - t.angle;
        if (d > Math.PI) d -= Math.PI * 2;
        if (d < -Math.PI) d += Math.PI * 2;
        const now = performance.now();
        const dt = Math.max(1, now - t.time) / 1000;
        t.angle = a;
        t.time = now;
        if (t.mode === "scratch") {
          api.deck(deck, { type: "scratchMove", value: (d / (Math.PI * 2)) * SECS_PER_TURN });
        } else {
          const turnsPerSec = d / (Math.PI * 2) / dt;
          const bend = Math.max(-0.2, Math.min(0.2, turnsPerSec * 0.12));
          api.deck(deck, { type: "setBend", value: bend });
          window.clearTimeout(nudgeTimer.current);
          nudgeTimer.current = window.setTimeout(endNudge, 80);
        }
      }}
      onPointerUp={() => {
        if (touch.current?.mode === "scratch") api.deck(deck, { type: "scratchTouch", value: false });
        else endNudge();
        touch.current = null;
      }}
      onPointerCancel={() => {
        if (touch.current?.mode === "scratch") api.deck(deck, { type: "scratchTouch", value: false });
        touch.current = null;
      }}
      title="Центр — скретч (режим VINYL), край — подтолкнуть темп"
    >
      <canvas ref={ref} />
    </div>
  );
}
