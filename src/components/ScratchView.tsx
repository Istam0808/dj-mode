// The scratch view: two decks' waves upright beside the crossfader, the
// volume faders between them, and the helpers for scratching by hand.
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { beatAt, timeOf, type Grid } from "../lib/grid";
import { useCanvas, useEscape } from "../lib/hooks";
import { pal } from "../lib/palette";
import { showScratchView, useScratch } from "../lib/scratchStore";
import { DECK_COLORS, DECK_NAMES, live, livePosition, liveSlipPosition, useStore } from "../lib/store";
import { Fader } from "./Fader";
import { VuMeter } from "./VuMeter";
import { drawBands, hotCueColor, ON_DATA } from "./waveDraw";

/** Seconds of the track from the bottom of the wave to the top. */
const secondsShown = (deck: number) => Math.max(1, useStore.getState().waveZoom / 2) * (1 + (live.status?.decks[deck]?.tempo ?? 0));

/** A deck's wave with the future above. The hand on it is the hand on the
 * record: down plays forward. */
function UprightWave({ deck }: { deck: number }) {
  const touch = useRef<number | null>(null);
  const ref = useCanvas((ctx, w, h, now) => {
    const info = useStore.getState().decks[deck];
    const snap = live.status?.decks[deck];
    const color = pal.deck[deck];
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    const middle = Math.round(h / 2);
    if (info.waveform && snap?.loaded && snap.trackId === info.trackId) {
      const pos = livePosition(deck, now);
      const pps = h / secondsShown(deck);
      // Along the wave: 0 at the bottom, h at the top.
      const tAt = (u: number) => pos + (u - middle) / pps;
      const uAt = (t: number) => middle + (t - pos) * pps;
      ctx.save();
      // A quarter turn, in whole numbers: (u, v) → (v, h − u).
      ctx.transform(0, -1, 1, 0, 0, h);
      if (snap.loop) {
        const a = uAt(snap.loop.start);
        ctx.fillStyle = snap.loop.active ? pal.greenA[16] : pal.inkA[6];
        ctx.fillRect(a, 0, uAt(snap.loop.end) - a, w);
      }
      const floating = info.bpm != null && info.anchors.length >= 2;
      const grid: Grid | null = floating ? { bpm: info.bpm!, firstBeat: info.firstBeat, anchors: info.anchors } : snap.bpm ? { bpm: snap.bpm, firstBeat: snap.firstBeat } : null;
      if (grid) {
        const b0 = Math.ceil(beatAt(grid, tAt(0)));
        const b1 = Math.floor(beatAt(grid, tAt(h)));
        for (let b = b0; b <= b1 && b - b0 < 500; b++) {
          ctx.fillStyle = b % 4 === 0 ? pal.inkA[28] : pal.inkA[9];
          ctx.fillRect(Math.round(uAt(timeOf(grid, b))), 0, 1, w);
        }
      }
      const rate = info.waveformRate;
      drawBands(ctx, info.waveform, 0, h, 1, (u) => tAt(u) * rate, w / 2, w / 2 - 4);
      ctx.fillStyle = pal.waveBgA[45];
      ctx.fillRect(0, 0, middle, w);
      ctx.restore();

      // The numbers stand upright.
      ctx.font = 'bold 10px Inter, "Segoe UI", system-ui, sans-serif';
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      for (let i = 0; i < snap.hotCues.length; i++) {
        const c = snap.hotCues[i];
        if (c == null) continue;
        const y = Math.round(h - uAt(c));
        if (y < -14 || y > h + 14) continue;
        ctx.fillStyle = hotCueColor(info.hotLabels, i);
        ctx.fillRect(0, y, w, 2);
        ctx.fillRect(0, y - 14, 14, 14);
        ctx.fillStyle = ON_DATA;
        ctx.fillText(String(i + 1), 7, y - 7);
      }
      const ghost = liveSlipPosition(deck, now);
      if (ghost != null) {
        const y = Math.round(h - uAt(ghost));
        ctx.fillStyle = pal.inkA[75];
        for (let x = 0; x < w; x += 6) ctx.fillRect(x, y, 3, 2);
      }
    } else {
      ctx.fillStyle = pal.inkA[25];
      ctx.font = '12px Inter, "Segoe UI", system-ui, sans-serif';
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(info.loading ? "Загрузка…" : info.analyzing ? "Анализ…" : "", w / 2, h / 4);
    }
    const y = h - middle;
    ctx.fillStyle = pal.shadowA[60];
    ctx.fillRect(0, y - 3, w, 2);
    ctx.fillRect(0, y + 1, w, 2);
    ctx.fillStyle = color;
    ctx.fillRect(0, y - 1, w, 2);
  });

  const release = () => {
    if (touch.current == null) return;
    touch.current = null;
    api.deck(deck, { type: "scratchTouch", value: false });
  };
  // Closed (Esc) or turned to the other deck with the hand still on it.
  const latest = useRef(release);
  latest.current = release;
  useEffect(() => () => latest.current(), []);

  return (
    <canvas
      ref={ref}
      className="scr-wave"
      title="Тяните волну — это скретч рукой: вниз — вперёд. Колесо — масштаб"
      onPointerDown={(e) => {
        if (e.button !== 0 || !live.status?.decks[deck]?.loaded) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        touch.current = e.clientY;
        api.deck(deck, { type: "scratchTouch", value: true });
      }}
      onPointerMove={(e) => {
        if (touch.current == null) return;
        const dy = e.clientY - touch.current;
        touch.current = e.clientY;
        if (dy) api.deck(deck, { type: "scratchMove", value: (dy * secondsShown(deck)) / Math.max(1, e.currentTarget.clientHeight) });
      }}
      onPointerUp={release}
      onPointerCancel={release}
      onLostPointerCapture={release}
      onWheel={(e) => {
        const z = useStore.getState().waveZoom * (e.deltaY > 0 ? 1.12 : 1 / 1.12);
        useStore.setState({ waveZoom: Math.max(2, Math.min(32, z)) });
      }}
    />
  );
}

/** One deck: its wave outside, its fader and level toward the middle. */
function Side({ deck, other, onSwap }: { deck: number; other: number; onSwap: (() => void) | null }) {
  const volume = useStore((s) => s.channels[deck].volume);
  const setChannel = useStore((s) => s.setChannel);
  const noReverse = useStore((s) => s.status?.decks[deck]?.noReverse ?? false);
  const beatHold = useStore((s) => s.status?.decks[deck]?.beatHold ?? false);
  const canCopy = useStore((s) => !!s.status?.decks[other]?.loaded);
  const swapTo = DECK_NAMES[(deck + 2) % 4];
  return (
    <div className={`scr-side ${deck % 2 ? "scr-right" : ""}`} style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}>
      <div className="scr-play">
        <UprightWave key={deck} deck={deck} />
        <div className="scr-level">
          {onSwap ? (
            <button className="scr-letter" onClick={onSwap} title={`Показать деку ${swapTo}`}>
              {DECK_NAMES[deck]}
            </button>
          ) : (
            <span className="scr-letter">{DECK_NAMES[deck]}</span>
          )}
          <div className="channel-fader">
            <Fader className="volume-fader" value={volume} defaultValue={1} onChange={(v) => setChannel(deck, { volume: v })} color={DECK_COLORS[deck]} title="Громкость канала" />
            <VuMeter read={() => live.status?.decks[deck]?.peak ?? null} stereo />
          </div>
        </div>
      </div>
      <button className={`small ${noReverse ? "on" : ""}`} aria-pressed={noReverse} onClick={() => api.deck(deck, { type: "setNoReverse", value: !noReverse })} title="Звук молчит, пока пластинка идёт назад">
        Без обратного хода
      </button>
      <button
        className={`small ${beatHold ? "on" : ""}`}
        aria-pressed={beatHold}
        onClick={() => api.deck(deck, { type: "setBeatHold", value: !beatHold })}
        title="После скретча дека снова в доле; с SYNC темп меняется у обеих дек вместе"
      >
        Держать долю
      </button>
      <button
        className="small"
        disabled={!canCopy}
        onClick={() => api.cloneDeck(other, deck).catch((e) => useStore.getState().notify(String(e)))}
        title="Тот же трек с того же места, в том же темпе"
      >
        Копия деки {DECK_NAMES[other]}
      </button>
    </div>
  );
}

/** Over the channels while open; the crossfader stays in reach under it. */
export function ScratchView() {
  const open = useScratch((s) => s.open);
  const four = useStore((s) => s.fourDecks);
  // Which of A/C and of B/D is out.
  const [lower, setLower] = useState<[boolean, boolean]>([false, false]);
  const box = useRef<HTMLDivElement>(null);
  useEscape(open, box, () => showScratchView(false));
  if (!open) return null;
  const left = four && lower[0] ? 2 : 0;
  const right = four && lower[1] ? 3 : 1;
  return (
    <div className="scr-view" ref={box} role="group" aria-label="Скретч: волны двух дек">
      <header>
        <span>СКРЕТЧ</span>
        <button className="icon-btn" onClick={() => showScratchView(false)} title="Свернуть (Esc)" aria-label="Свернуть">
          ×
        </button>
      </header>
      <div className="scr-sides">
        <Side deck={left} other={right} onSwap={four ? () => setLower([!lower[0], lower[1]]) : null} />
        <Side deck={right} other={left} onSwap={four ? () => setLower([lower[0], !lower[1]]) : null} />
      </div>
    </div>
  );
}
