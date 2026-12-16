import { useCanvas } from "../lib/hooks";
import { DECK_COLORS, DECK_NAMES, live, livePosition, liveSlipPosition, shownDecks, useStore } from "../lib/store";
import { drawBands, HOT_CUE_COLORS } from "./waveDraw";

/** Scrolling waveform of one deck, playhead in the middle, beat grid behind. */
function ScrollingWave({ deck }: { deck: number }) {
  const color = DECK_COLORS[deck];

  const ref = useCanvas((ctx, w, h, now) => {
    const st = useStore.getState();
    const info = st.decks[deck];
    const snap = live.status?.decks[deck];
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = "#0c0f15";
    ctx.fillRect(0, 0, w, h);

    const mid = h / 2;
    const center = Math.round(w / 2);

    if (!info.waveform || !snap?.loaded || snap.trackId !== info.trackId) {
      ctx.fillStyle = "rgba(255,255,255,0.25)";
      ctx.font = "12px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      const msg = info.loading ? "Загрузка…" : info.analyzing ? "Анализ трека…" : "";
      ctx.fillText(msg, center, mid);
      ctx.fillStyle = color;
      ctx.fillRect(center - 1, 0, 2, h);
      return;
    }

    const pos = livePosition(deck, now);
    // Show real time across the width, so synced decks line up visually.
    const visible = st.waveZoom * (1 + snap.tempo);
    const pps = w / visible;
    const tAt = (x: number) => pos + (x - center) / pps;
    const xAt = (t: number) => center + (t - pos) * pps;

    // Loop region.
    if (snap.loop) {
      const a = xAt(snap.loop.start);
      const b = xAt(snap.loop.end);
      ctx.fillStyle = snap.loop.active ? "rgba(62,224,143,0.16)" : "rgba(255,255,255,0.06)";
      ctx.fillRect(a, 0, b - a, h);
    }

    // Beat grid: thin lines for beats, brighter for bar starts.
    const bpm = snap.bpm;
    if (bpm) {
      const beat = 60 / bpm;
      const first = snap.firstBeat;
      const b0 = Math.ceil((tAt(0) - first) / beat);
      const b1 = Math.floor((tAt(w) - first) / beat);
      for (let b = b0; b <= b1; b++) {
        const x = Math.round(xAt(first + b * beat)) + 0.5;
        const bar = ((b % 4) + 4) % 4 === 0;
        ctx.fillStyle = bar ? "rgba(255,255,255,0.28)" : "rgba(255,255,255,0.09)";
        ctx.fillRect(x, 0, 1, h);
        if (bar) ctx.fillRect(x - 2, 0, 5, 3);
      }
    }

    const rate = info.waveformRate;
    drawBands(ctx, info.waveform, 0, w, 1, (x) => tAt(x) * rate, mid, mid - 4);

    // Already played: dim.
    ctx.fillStyle = "rgba(12,15,21,0.45)";
    ctx.fillRect(0, 0, center, h);

    // Cue and hot cues.
    const cx = xAt(snap.cue);
    ctx.fillStyle = "#ffffff";
    ctx.beginPath();
    ctx.moveTo(cx - 5, 0);
    ctx.lineTo(cx + 5, 0);
    ctx.lineTo(cx, 7);
    ctx.fill();
    snap.hotCues.forEach((c, i) => {
      if (c == null) return;
      const x = Math.round(xAt(c));
      if (x < -20 || x > w + 20) return;
      ctx.fillStyle = HOT_CUE_COLORS[i];
      ctx.fillRect(x, 0, 2, h);
      ctx.fillRect(x, h - 14, 14, 14);
      ctx.fillStyle = "#000";
      ctx.font = "bold 10px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(i + 1), x + 7, h - 7);
    });

    // Where the track runs underneath a slip action or loop roll.
    const ghost = liveSlipPosition(deck, now);
    if (ghost != null) {
      const x = Math.round(xAt(ghost));
      ctx.fillStyle = "rgba(255,255,255,0.75)";
      for (let y = 0; y < h; y += 6) ctx.fillRect(x, y, 2, 3);
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.moveTo(x - 5, h);
      ctx.lineTo(x + 6, h);
      ctx.lineTo(x + 1, h - 7);
      ctx.fill();
    }

    // Playhead.
    ctx.fillStyle = color;
    ctx.fillRect(center - 1, 0, 2, h);
    ctx.fillStyle = "rgba(0,0,0,0.6)";
    ctx.fillRect(center - 3, 0, 2, h);
    ctx.fillRect(center + 1, 0, 2, h);
  });

  return (
    <div className="wave-row" style={{ "--deck": color } as React.CSSProperties}>
      <span className="wave-tag">{DECK_NAMES[deck]}</span>
      <canvas
        ref={ref}
        className="wave-canvas"
        onWheel={(e) => {
          const z = useStore.getState().waveZoom * (e.deltaY > 0 ? 1.12 : 1 / 1.12);
          useStore.setState({ waveZoom: Math.max(2, Math.min(32, z)) });
        }}
      />
    </div>
  );
}

export function WaveformStrip() {
  const four = useStore((s) => s.fourDecks);
  return (
    <div className={`wave-strip ${four ? "four" : ""}`} title="Колесо мыши — масштаб">
      {shownDecks(four).map((d) => (
        <ScrollingWave key={d} deck={d} />
      ))}
    </div>
  );
}
