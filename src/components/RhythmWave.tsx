// The common wave: the tracks of all playing decks drawn over each other
// round one playhead, on one axis of heard time, so kicks that are together
// fall together. Above it the beat of the leader and each deck's place in
// its phrase. Mounted only while it is on.
import { useEffect, useRef } from "react";
import { api } from "../lib/api";
import { useAnimationFrame, useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";
import { usePicks } from "../lib/picks";
import { barBeat, drawnDecks, eachBeat, phraseOrigin, sliderToZoom, waveAxis, waveGrid, ZOOM_MAX, ZOOM_MIN, zoomToSlider, type RhythmMode } from "../lib/rhythm";
import { DECKS, live, livePosition, shownDecks, useStore } from "../lib/store";
import { setWaveView, setZoom, useWaveView } from "../lib/waveView";
import { PhraseMeter, phrasePlace } from "./PhraseMeter";
import { drawBands, drawDeckShape, drawLyrics, drawStemShape } from "./waveDraw";
import { lyricsOf } from "./waveLyrics";

/** Quieter than this in the room a deck counts as not heard there (as in
 * the history and the picks: HEARD_GAIN in lists.rs). */
const HEARD_GAIN = 0.05;

/** The decks on the wave this moment, by the engine's latest word. */
const drawnNow = () => drawnDecks(live.status?.decks ?? [], shownDecks(useStore.getState().fourDecks), usePicks.getState().lead);

/** 1-2-3-4 of the leader. */
function BeatKeeper() {
  const ref = useRef<HTMLSpanElement>(null);
  useAnimationFrame((now) => {
    const { lead } = drawnNow();
    const p = lead == null ? null : phrasePlace(lead, now);
    const beat = p ? String(barBeat(p)) : "";
    if (ref.current && ref.current.dataset.beat !== beat) ref.current.dataset.beat = beat;
  });
  return (
    <span ref={ref} className="rw-beats" title="Доли такта ведущей деки">
      <i />
      <i />
      <i />
      <i />
    </span>
  );
}

const MODES: { id: RhythmMode; label: string; title: string }[] = [
  { id: "decks", label: "Деки", title: "У каждой деки свой цвет; где бочки совпали, цвета складываются" },
  { id: "bands", label: "Частоты", title: "Низ, середина и верх своими цветами: ведущая дека над линией, остальные под ней" },
  { id: "stems", label: "Стемы", title: "Бочка ярко, остальное бледно, выключенные стемы серые" },
];

/** Why a deck is drawn whole in the mode «Стемы». */
function useNoStems(decks: number[], on: boolean): string | null {
  return useStore((s) => {
    if (!on) return null;
    const without = decks.filter((d) => s.status?.decks[d]?.loaded && !s.status.decks[d].stems);
    if (!without.length) return null;
    if (s.stemsMode === "off") return "Стемы выключены в настройках";
    const long = without.every((d) => s.stems[d]?.trackId === s.status?.decks[d]?.trackId && s.stems[d]?.state === "long");
    return long ? "Трек длиннее 20 минут на стемы не делится: дека нарисована целиком" : "Стемы ещё не готовы: дека нарисована целиком";
  });
}

function Modes({ decks }: { decks: number[] }) {
  const mode = useWaveView((s) => s.mode);
  const noStems = useNoStems(decks, mode === "stems");
  return (
    <span className="rw-modes">
      {MODES.map((m) => (
        <button
          key={m.id}
          className={`chip ${mode === m.id ? "on" : ""}`}
          aria-pressed={mode === m.id}
          title={(m.id === "stems" && noStems) || m.title}
          onClick={() => setWaveView({ mode: m.id })}
        >
          {m.label}
        </button>
      ))}
    </span>
  );
}

function Zoom() {
  const zoom = useStore((s) => s.waveZoom);
  return (
    <input
      className="rw-zoom"
      type="range"
      min={zoomToSlider(ZOOM_MIN)}
      max={zoomToSlider(ZOOM_MAX)}
      step={0.05}
      value={zoomToSlider(zoom)}
      title="Масштаб: сколько секунд видно"
      aria-label="Масштаб волн"
      onChange={(e) => setZoom(sliderToZoom(Number(e.target.value)))}
      // A slider that keeps the focus takes the keys of the decks.
      onPointerUp={(e) => e.currentTarget.blur()}
    />
  );
}

/** A deck's stems as bytes, while `on`: asked for when they are ready, and
 * again when new ones came. */
function useStemWave(deck: number, on: boolean) {
  const kept = useRef<{ trackId: number; data: Uint8Array } | null>(null);
  const trackId = useStore((s) => s.decks[deck].trackId);
  const said = useStore((s) => s.stems[deck]);
  const have = useStore((s) => s.status?.decks[deck]?.trackId === s.decks[deck].trackId && !!s.status?.decks[deck]?.stems);
  const news = said?.trackId === trackId && said.state === "ready" ? said : null;
  useEffect(() => {
    if (kept.current && (!on || kept.current.trackId !== trackId)) kept.current = null;
    if (!on || !trackId || (!news && !have)) return;
    let gone = false;
    api.stemWave(deck, trackId).then(
      (data) => {
        if (!gone && data.length) kept.current = { trackId, data };
      },
      // Not ready after all, or another track by now: drawn whole.
      () => undefined,
    );
    return () => {
      gone = true;
    };
  }, [deck, on, trackId, news, have]);
  return kept;
}

/** Of the decks drawn, the leader and the loudest other: a low wave has no
 * room for the marks of more. */
function marked(decks: number[], lead: number | null, most: number): number[] {
  if (decks.length <= most) return decks;
  const gain = (d: number) => (d === lead ? 2 : (live.status?.decks[d].outGain ?? 0));
  const loudest = [...decks].sort((a, b) => gain(b) - gain(a)).slice(0, most);
  return decks.filter((d) => loudest.includes(d));
}

function CommonCanvas() {
  const stemsOn = useWaveView((s) => s.mode === "stems");
  const stems = Array.from({ length: DECKS }, (_, d) => useStemWave(d, stemsOn));

  const ref = useCanvas((ctx, w, h, now) => {
    const st = useStore.getState();
    const view = useWaveView.getState();
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    const center = Math.round(w / 2);

    const { lead, decks } = drawnNow();
    const drawn = decks.filter((d) => st.decks[d].waveform && live.status?.decks[d].trackId === st.decks[d].trackId);
    if (!drawn.length) {
      const busy = decks.some((d) => st.decks[d].loading || st.decks[d].analyzing);
      ctx.fillStyle = pal.inkA[45];
      ctx.font = "12px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(busy ? "Анализ трека…" : "Загрузите трек", center, h / 2);
      return;
    }

    const low = h < 44;
    const lines = marked(drawn, lead, h < 64 ? 2 : DECKS);
    const lineH = low ? 4 : 6;
    const marksH = lines.length * lineH;
    const waveH = h - marksH - 3;
    const mid = waveH / 2;
    const half = mid - 1;

    // The leader last, over the others; every deck by the same clock.
    const order = drawn.filter((d) => d !== lead).concat(drawn.filter((d) => d === lead));
    const views = order.map((d) => {
      const info = st.decks[d];
      const snap = live.status!.decks[d];
      const axis = waveAxis(livePosition(d, now), snap.tempo, w, st.waveZoom);
      return { d, info, snap, ...axis, data: info.waveform!, binAt: (x: number) => axis.tAt(x) * info.waveformRate, alpha: snap.outGain > HEARD_GAIN ? 1 : 0.45 };
    });

    if (view.mode === "bands") {
      const part = (y: number, ph: number, draw: () => void) => {
        ctx.save();
        ctx.beginPath();
        ctx.rect(0, y, w, ph);
        ctx.clip();
        draw();
        ctx.restore();
      };
      for (const v of views) {
        if (views.length === 1) drawBands(ctx, v.data, 0, w, 2, v.binAt, mid, half, v.alpha);
        else if (v.d === lead) part(0, mid, () => drawBands(ctx, v.data, 0, w, 2, v.binAt, mid, half, v.alpha));
        else part(mid, waveH - mid, () => drawBands(ctx, v.data, 0, w, 2, v.binAt, mid, half, v.alpha * 0.75));
      }
      if (views.length > 1) {
        ctx.fillStyle = pal.inkA[25];
        ctx.fillRect(0, Math.round(mid), w, 1);
      }
    } else {
      const parts = views.map((v) => {
        const kept = view.mode === "stems" ? stems[v.d].current : null;
        return kept?.trackId === v.info.trackId ? kept.data : null;
      });
      // Two lights on black make white, two inks on paper make black.
      ctx.globalCompositeOperation = pal.light ? "multiply" : "lighter";
      views.forEach((v, i) => {
        if (parts[i]) drawStemShape(ctx, parts[i], v.snap.stemGains, 0, w, 2, v.binAt, mid, half, "heard", pal.deck[v.d], v.alpha);
        else drawDeckShape(ctx, v.data, 0, w, 2, v.binAt, mid, half, pal.deck[v.d], v.alpha);
      });
      // What is muted shows only where nothing heard is brighter.
      ctx.globalCompositeOperation = pal.light ? "darken" : "lighten";
      views.forEach((v, i) => {
        if (parts[i]) drawStemShape(ctx, parts[i], v.snap.stemGains, 0, w, 2, v.binAt, mid, half, "muted", pal.partGrey, v.alpha);
      });
      ctx.globalCompositeOperation = "source-over";
    }

    // Already played: dim.
    ctx.fillStyle = pal.waveBgA[45];
    ctx.fillRect(0, 0, center, waveH);

    // A line of marks per deck: beats, bars, and phrases from top to bottom.
    for (const v of views) {
      const line = lines.indexOf(v.d);
      const grid = line < 0 ? null : waveGrid(v.info, v.snap);
      if (!grid) continue;
      const y = h - marksH + line * lineH + lineH / 2;
      const beats = (v.pps * 60) / grid.bpm >= 5;
      const [small, big] = low ? [2, 4] : [3, 5];
      ctx.globalAlpha = v.alpha;
      ctx.fillStyle = pal.deck[v.d];
      eachBeat(grid, v.tAt(0), v.tAt(w), phraseOrigin(grid, v.info.structure?.phrases ?? null), (t, kind) => {
        const x = Math.round(v.xAt(t));
        if (kind === 2) ctx.fillRect(x - 1, h - marksH - 4, 2, marksH + 4);
        const s = kind ? big : small;
        if (kind || beats) ctx.fillRect(x - s / 2, y - s / 2, s, s);
      });
    }
    ctx.globalAlpha = 1;

    const first = views[views.length - 1];
    const words = view.lyrics && first.d === lead ? lyricsOf(first.d, first.info.trackId) : null;
    if (words) drawLyrics(ctx, words.lines, first.xAt, livePosition(first.d, now), 1, w, pal.deck[first.d], words.fits);

    ctx.fillStyle = pal.ink;
    ctx.fillRect(center - 1, 0, 2, h);
    ctx.fillStyle = pal.shadowA[60];
    ctx.fillRect(center - 3, 0, 2, h);
    ctx.fillRect(center + 1, 0, 2, h);
  });

  return <canvas ref={ref} className="wave-canvas" />;
}

export function RhythmWave() {
  // A string: made anew thirty times a second, React sees only a change.
  const key = useStore((s) => {
    const { lead, decks } = drawnDecks(s.status?.decks ?? [], shownDecks(s.fourDecks), usePicks.getState().lead);
    return `${lead ?? ""}|${decks.join(",")}`;
  });
  const [first, rest] = key.split("|");
  const lead = first ? Number(first) : null;
  const decks = rest ? rest.split(",").map(Number) : [];
  return (
    <div className="rw-row">
      <div className="rw-head">
        <BeatKeeper />
        {decks.map((d) => (
          <PhraseMeter key={d} deck={d} lead={lead} />
        ))}
        <Modes decks={decks} />
        <Zoom />
      </div>
      <div className="rw-canvas">
        <CommonCanvas />
      </div>
    </div>
  );
}
