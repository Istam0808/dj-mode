import { beatAt, timeOf, type Grid } from "../lib/grid";
import { useCanvas } from "../lib/hooks";
import { DECK_COLORS, DECK_NAMES, live, livePosition, liveSlipPosition, shownDecks, useStore } from "../lib/store";
import { drawBands, fitText, hotCueColor, hotCueName } from "./waveDraw";

/** Marks of a floating grid's anchors. */
const ANCHOR_COLOR = "#ffb547";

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

    // Beat grid: thin lines for beats, brighter for bar starts. The
    // snapshot has the grid where the playhead is; a floating grid is drawn
    // from its anchors, so lines further off are right too.
    const floating = info.bpm != null && info.anchors.length >= 2;
    const grid: Grid | null = floating ? { bpm: info.bpm!, firstBeat: info.firstBeat, anchors: info.anchors } : snap.bpm ? { bpm: snap.bpm, firstBeat: snap.firstBeat } : null;
    if (grid) {
      const b0 = Math.ceil(beatAt(grid, tAt(0)));
      const b1 = Math.floor(beatAt(grid, tAt(w)));
      for (let b = b0; b <= b1 && b - b0 < 2000; b++) {
        const x = Math.round(xAt(timeOf(grid, b))) + 0.5;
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

    // A floating grid's anchors: a line through the beat they hold, and a
    // mark at its foot.
    ctx.fillStyle = ANCHOR_COLOR;
    for (const [, t] of floating ? info.anchors : []) {
      const x = Math.round(xAt(t));
      if (x < -6 || x > w + 6) continue;
      ctx.globalAlpha = 0.5;
      ctx.fillRect(x, 0, 1, h);
      ctx.globalAlpha = 1;
      ctx.beginPath();
      ctx.moveTo(x + 0.5, h - 10);
      ctx.lineTo(x + 5, h - 5);
      ctx.lineTo(x + 0.5, h);
      ctx.lineTo(x - 4, h - 5);
      ctx.fill();
    }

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
      if (x < -170 || x > w + 20) return;
      const col = hotCueColor(info.hotLabels, i);
      ctx.fillStyle = col;
      ctx.fillRect(x, 0, 2, h);
      ctx.fillRect(x, h - 14, 14, 14);
      ctx.fillStyle = "#000";
      ctx.font = "bold 10px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(i + 1), x + 7, h - 7);
      // Its name, on a dark tab after the flag.
      const name = hotCueName(info.hotLabels, i);
      if (name) {
        ctx.font = "600 10px Inter, \"Segoe UI\", system-ui, sans-serif";
        ctx.textAlign = "left";
        const text = fitText(ctx, name, 140);
        ctx.fillStyle = "rgba(12,15,21,0.8)";
        ctx.fillRect(x + 14, h - 14, ctx.measureText(text).width + 8, 14);
        ctx.fillStyle = col;
        ctx.fillText(text, x + 18, h - 7);
      }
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
