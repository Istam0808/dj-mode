import { useEffect, useRef } from "react";
import { beatAt, timeOf } from "../lib/grid";
import { useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";
import { waveAxis, waveGrid } from "../lib/rhythm";
import { DECK_COLORS, DECK_NAMES, live, livePosition, liveSlipPosition, shownDecks, useStore } from "../lib/store";
import { restoreZoom, setWaveView, useWaveView, wheelZoom } from "../lib/waveView";
import { useVideo } from "../video/feed";
import { RhythmWave } from "./RhythmWave";
import { lyricsOf } from "./waveLyrics";
import { drawBands, drawFlag, drawLyrics, drawSections, fitText, FLAG_FONT, hotCueColor, hotCueName, label, ON_DATA, type Label } from "./waveDraw";
import { formatTime } from "../lib/format";
import { mixLine, partLabel } from "../lib/mixTiming";
import { useMix } from "../lib/mixwatch";
import type { MixAdvice, Part, TrackStructure } from "../lib/types";

const PARTS: Part[] = ["intro", "main", "break", "drop", "outro"];
/** Section names, measured once. */
const PART_LABELS = Object.fromEntries(PARTS.map((p) => [p, label(partLabel(p))])) as Record<Part, Label>;
const DROP = label("ДРОП");
/** Where the deck's letter ends. */
const TAG_W = 32;
const SMALL_FONT = "600 9px Inter, \"Segoe UI\", system-ui, sans-serif";

/** Texts the mix plan and the structure put on a wave, made when they
 * change rather than every frame. */
interface Marks {
  advice: MixAdvice | null;
  structure: TrackStructure | null;
  /** «ПЕРЕХОД 3:44 · 8 т.» and «ВХОД 0:32». */
  out: Label | null;
  entry: Label | null;
  /** Phrase numbers, from 1. */
  nums: string[];
}

/** Scrolling waveform of one deck, playhead in the middle, beat grid behind. */
function ScrollingWave({ deck }: { deck: number }) {
  const marks = useRef<Marks>({ advice: null, structure: null, out: null, entry: null, nums: [] });

  const ref = useCanvas((ctx, w, h, now) => {
    const st = useStore.getState();
    const info = st.decks[deck];
    const snap = live.status?.decks[deck];
    const color = pal.deck[deck];
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);

    const mid = h / 2;

    if (!info.waveform || !snap?.loaded || snap.trackId !== info.trackId) {
      ctx.fillStyle = pal.inkA[25];
      ctx.font = "12px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      const msg = info.loading ? "Загрузка…" : info.analyzing ? "Анализ трека…" : "";
      ctx.fillText(msg, Math.round(w / 2), mid);
      ctx.fillStyle = color;
      ctx.fillRect(Math.round(w / 2) - 1, 0, 2, h);
      return;
    }

    const pos = livePosition(deck, now);
    // Show real time across the width, so synced decks line up visually.
    const { center, tAt, xAt } = waveAxis(pos, snap.tempo, w, st.waveZoom);

    // Loop region.
    if (snap.loop) {
      const a = xAt(snap.loop.start);
      const b = xAt(snap.loop.end);
      ctx.fillStyle = snap.loop.active ? pal.greenA[16] : pal.inkA[6];
      ctx.fillRect(a, 0, b - a, h);
    }

    // Beat grid: thin lines for beats, brighter for bar starts.
    const floating = info.bpm != null && info.anchors.length >= 2;
    const grid = waveGrid(info, snap);
    if (grid) {
      const b0 = Math.ceil(beatAt(grid, tAt(0)));
      const b1 = Math.floor(beatAt(grid, tAt(w)));
      for (let b = b0; b <= b1 && b - b0 < 2000; b++) {
        const x = Math.round(xAt(timeOf(grid, b))) + 0.5;
        const bar = ((b % 4) + 4) % 4 === 0;
        ctx.fillStyle = bar ? pal.inkA[28] : pal.inkA[9];
        ctx.fillRect(x, 0, 1, h);
        if (bar) ctx.fillRect(x - 2, 0, 5, 3);
      }
    }

    const m = marks.current;
    const struct = info.structure;
    if (m.structure !== struct) {
      m.structure = struct;
      m.nums = struct ? struct.phrases.map((_, i) => String(i + 1)) : [];
    }
    // Phrase lines: over the bar lines, under the waveform.
    if (struct) {
      ctx.fillStyle = pal.inkA[50];
      for (let i = 0; i < struct.phrases.length; i++) {
        const x = Math.round(xAt(struct.phrases[i]));
        if (x >= -2 && x <= w) ctx.fillRect(x, 0, 2, h);
      }
    }

    const rate = info.waveformRate;
    drawBands(ctx, info.waveform, 0, w, 1, (x) => tAt(x) * rate, mid, mid - 4);

    // The mix planned from this deck into the next, or into this deck.
    const mix = useMix.getState();
    const a = mix.advice;
    if (m.advice !== a) {
      m.advice = a;
      m.out = a ? label(`ПЕРЕХОД ${mixLine({ ...a, inAt: null })}`) : null;
      m.entry = a?.inAt != null ? label(`ВХОД ${formatTime(a.inAt)}`) : null;
    }
    const path = info.meta?.path;
    const out = a && mix.from === deck && a.from === path ? a : null;
    const into = a && mix.to === deck && a.to === path && a.inAt != null ? a : null;
    if (out) {
      const x0 = xAt(out.outAt);
      const x1 = xAt(out.outAt + out.len);
      if (x1 >= 0 && x0 <= w) {
        ctx.fillStyle = pal.mixA[18];
        ctx.fillRect(x0, 0, x1 - x0, h);
        ctx.fillStyle = pal.mix;
        ctx.globalAlpha = 0.6;
        ctx.fillRect(Math.round(x1), 0, 1, h);
        ctx.globalAlpha = 1;
      }
    }

    if (struct) {
      drawSections(ctx, struct.parts, xAt, h - 4, 4, color, w);
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.font = SMALL_FONT;
      ctx.fillStyle = pal.inkA[60];
      for (let i = 0; i < struct.phrases.length; i++) {
        const x = Math.round(xAt(struct.phrases[i]));
        if (x >= -24 && x <= w) ctx.fillText(m.nums[i], x + 5, 8);
      }
      // Part names above the band; a part begun off screen keeps its name
      // at the left edge until the next one pushes it off. Too tight in
      // the four-deck view.
      if (h >= 44) {
        ctx.font = FLAG_FONT;
        for (let i = 0; i < struct.parts.length; i++) {
          const p = struct.parts[i];
          const l = PART_LABELS[p.part];
          if (l.w < 0) l.w = ctx.measureText(l.text).width + 8;
          const xa = xAt(p.from);
          const xb = xAt(p.to);
          let x = Math.max(xa, 0);
          if (x + l.w > xb - 2) x = xb - 2 - l.w;
          if (x < xa || x > w || x + l.w < 0) continue;
          ctx.fillStyle = pal.waveBgA[75];
          ctx.fillRect(x, h - 18, l.w, 13);
          ctx.fillStyle = p.part === "intro" || p.part === "outro" ? pal.ruler : p.part === "break" ? pal.ruler2 : color;
          ctx.fillText(l.text, x + 4, h - 11);
        }
      }
    }

    // Already played: dim.
    ctx.fillStyle = pal.waveBgA[45];
    ctx.fillRect(0, 0, center, h);

    // The words: under the flags and over the names of the parts. In a low
    // wave that is where the kicks are, so there they go to the edge, and a
    // flag may lie over them.
    const words = h >= 36 && useWaveView.getState().lyrics ? lyricsOf(deck, info.trackId) : null;
    if (words) drawLyrics(ctx, words.lines, xAt, pos, h < 60 ? 1 : 14, w, color, words.fits, TAG_W);

    // Flags stay bright on the played side too.
    if (out && m.out) drawFlag(ctx, m.out, xAt(out.outAt), pal.mix, w, h, true);
    if (into && m.entry) {
      if (into.dropIn != null && struct?.mainAt != null) drawFlag(ctx, DROP, xAt(struct.mainAt), pal.green, w, h, false);
      drawFlag(ctx, m.entry, xAt(into.inAt!), pal.green, w, h, true);
    }

    // A floating grid's anchors: a line through the beat they hold, and a
    // mark at its foot.
    ctx.fillStyle = pal.anchor;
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
    ctx.fillStyle = pal.ink;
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
      ctx.fillStyle = ON_DATA;
      ctx.font = "bold 10px Inter, \"Segoe UI\", system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(i + 1), x + 7, h - 7);
      // Its name, on a tab of the ground after the flag. A cue's colour is
      // too pale to read on a light one.
      const name = hotCueName(info.hotLabels, i);
      if (name) {
        ctx.font = "600 10px Inter, \"Segoe UI\", system-ui, sans-serif";
        ctx.textAlign = "left";
        const text = fitText(ctx, name, 140);
        ctx.fillStyle = pal.waveBgA[80];
        ctx.fillRect(x + 14, h - 14, ctx.measureText(text).width + 8, 14);
        ctx.fillStyle = pal.light ? pal.ink : col;
        ctx.fillText(text, x + 18, h - 7);
      }
    });

    // Where the track runs underneath a slip action or loop roll.
    const ghost = liveSlipPosition(deck, now);
    if (ghost != null) {
      const x = Math.round(xAt(ghost));
      ctx.fillStyle = pal.inkA[75];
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
    ctx.fillStyle = pal.shadowA[60];
    ctx.fillRect(center - 3, 0, 2, h);
    ctx.fillRect(center + 1, 0, 2, h);
  });

  return (
    <div className="wave-row" style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}>
      <span className="wave-tag">{DECK_NAMES[deck]}</span>
      <canvas ref={ref} className="wave-canvas" />
    </div>
  );
}

/** Why the words of a track do not show on its wave, though it has some. */
function useUntimed(decks: number[]): string {
  const deck = useVideo((v) => {
    for (const d of decks) {
      const m = v.media[d];
      if (m?.lyrics && lyricsOf(d, m.trackId)?.lines.length === 0) return d;
    }
    return null;
  });
  return deck == null ? "" : `. Дека ${DECK_NAMES[deck]}: у текста нет времени строк — его можно расставить в «Текст песни…»`;
}

/** What the waves show: quiet until the pointer comes, or while on. */
function WaveTools({ decks }: { decks: number[] }) {
  const { rhythm, lyrics } = useWaveView();
  const untimed = useUntimed(decks);
  return (
    <div className="wave-tools">
      <button
        className={`chip ${rhythm ? "on" : ""}`}
        aria-pressed={rhythm}
        title="Общая волна: треки играющих дек друг на друге — видно, как совпадают бочки"
        onClick={() => setWaveView({ rhythm: !rhythm })}
      >
        Общая
      </button>
      <button className={`chip ${lyrics ? "on" : ""}`} aria-pressed={lyrics} title={`Текст песни на волне${untimed}`} onClick={() => setWaveView({ lyrics: !lyrics })}>
        Текст
      </button>
    </div>
  );
}

export function WaveformStrip() {
  const four = useStore((s) => s.fourDecks);
  const rhythm = useWaveView((s) => s.rhythm);
  const decks = shownDecks(four);
  useEffect(restoreZoom, []);
  return (
    <div className={`wave-strip ${four ? "four" : ""} ${rhythm ? "with-rhythm" : ""}`} title="Колесо мыши — масштаб" onWheel={(e) => wheelZoom(e.deltaY)}>
      {rhythm && <RhythmWave />}
      {decks.map((d) => (
        <ScrollingWave key={d} deck={d} />
      ))}
      <WaveTools decks={decks} />
    </div>
  );
}
