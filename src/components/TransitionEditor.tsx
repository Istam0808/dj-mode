import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { formatPoint, formatTime } from "../lib/format";
import { beatAt, bpmAt, timeOf, type Grid } from "../lib/grid";
import { useCanvas } from "../lib/hooks";
import { adviceLine, barsLabel, whyText } from "../lib/mixTiming";
import { DECK_COLORS, useStore } from "../lib/store";
import type { MixAdvice, TransitionInfo, TransitionSide } from "../lib/types";
import { drawBands, drawSections } from "./waveDraw";

/** Seconds shown before the mix starts and after it ends. */
const MARGIN = 20;
const MODE_LABEL = { smart: "Сведение", fade: "Плавно", cut: "Подряд" } as const;

/** A side's grid (floating, if it has anchors). */
function gridOf(side: TransitionSide): Grid | null {
  if (!side.grid) return null;
  const [bpm, firstBeat] = side.grid;
  return side.anchors.length >= 2 ? { bpm, firstBeat, anchors: side.anchors } : { bpm, firstBeat };
}

/** Speed of the incoming track against the outgoing one during the mix,
 *  from their tempos at the mix points. */
function rateIn(info: TransitionInfo, out: number, inn: number): number {
  const ga = gridOf(info.from);
  const gb = gridOf(info.to);
  if (info.mode !== "smart" || !ga || !gb) return 1;
  const a = bpmAt(ga, out);
  const b = bpmAt(gb, inn);
  // As the engine syncs: 1, 2 or ½ of the tempo, whichever is closest.
  return [1, 2, 0.5].map((m) => (a * m) / b).reduce((best, r) => (Math.abs(Math.log(r)) < Math.abs(Math.log(best)) ? r : best));
}

/** «Совет: начать на 3:44 — начало аутро; B с 0:32 — дроп B совпадёт с
 * концом перехода; 8 тактов. Темп B −1.6 % …» (`lockB`: B is on a deck
 * with Key Lock on, so that hint is left out). */
function adviceText(a: MixAdvice, lockB: boolean): string {
  const b = a.inAt != null ? `; B с ${formatTime(a.inAt)}${a.whyIn ? ` — ${whyText(a.whyIn, "in")}` : ""}` : "";
  const len = a.bars != null ? `; ${barsLabel(a.bars * 4)}` : "";
  const more = adviceLine(a, lockB);
  return `Совет: начать на ${formatTime(a.outAt)} — ${whyText(a.whyOut)}${b}${len}.${more ? ` ${more}` : ""}`;
}

/** Nearest beat of a track's grid, or `t` without one. */
function snapTo(side: TransitionSide, t: number): number {
  const g = gridOf(side);
  return g ? timeOf(g, Math.round(beatAt(g, t))) : t;
}

/** Where one track goes into the next: the outgoing track's mix out point
 * and the incoming one's mix in point, on one time line. */
export function TransitionEditor({ from, to, onClose }: { from: string; to: string; onClose: () => void }) {
  const notify = useStore((s) => s.notify);
  const phrasesOn = useStore((s) => !!s.automix?.settings.phrases);
  const lockB = useStore((s) => s.decks.some((d, i) => d.meta?.path === to && !!s.status?.decks[i]?.loaded && !!s.status?.decks[i]?.keyLock));
  const tracks = useStore((s) => s.library.tracks);
  const names = useMemo(() => {
    const name = (p: string) => {
      const t = tracks.find((x) => x.path === p);
      return t ? `${t.artist ? `${t.artist} — ` : ""}${t.title}` : (p.split(/[\\/]/).pop() ?? p);
    };
    return [name(from), name(to)];
  }, [tracks, from, to]);
  const [info, setInfo] = useState<TransitionInfo | null>(null);
  const [out, setOut] = useState<number | null>(null);
  const [inn, setInn] = useState<number | null>(null);
  const [snap, setSnap] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const waves = useRef<[Uint8Array | null, Uint8Array | null]>([null, null]);
  const view = useRef<{ info: TransitionInfo | null; out: number; inn: number }>({ info: null, out: 0, inn: 0 });
  const drag = useRef<{ lane: 0 | 1; x: number; start: number } | null>(null);

  useEffect(() => {
    let alive = true;
    api.transitionGet(from, to).then(
      (i) => {
        if (!alive) return;
        setInfo(i);
        setOut(i.from.point);
        setInn(i.to.point);
        [i.from, i.to].forEach((side, k) => {
          if (side.waveformRate) api.trackWaveform(side.path).then((w) => alive && (waves.current[k] = w), () => {});
        });
      },
      (e) => setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [from, to]);

  const outPt = out ?? info?.from.auto ?? 0;
  const inPt = inn ?? info?.to.auto ?? 0;
  view.current = { info, out: outPt, inn: inPt };

  const ref = useCanvas((ctx, w, h) => {
    const { info, out, inn } = view.current;
    ctx.fillStyle = "#0c0f15";
    ctx.fillRect(0, 0, w, h);
    if (!info) return;
    const len = info.len;
    const t0 = -MARGIN;
    const span = len + MARGIN * 2;
    const xAt = (tau: number) => ((tau - t0) / span) * w;
    const lane = h / 2;
    const r = rateIn(info, out, inn);

    // The mix itself, across both lanes.
    ctx.fillStyle = "rgba(255, 210, 61, 0.10)";
    ctx.fillRect(xAt(0), 0, Math.max(2, xAt(len) - xAt(0)), h);

    const sides: [TransitionSide, number, number][] = [
      [info.from, out, 1],
      [info.to, inn, r],
    ];
    sides.forEach(([side, pt, rate], k) => {
      const y = k * lane;
      // Track time at mix time `tau`.
      const at = (tau: number) => pt + tau * rate;
      const wf = waves.current[k];
      ctx.save();
      ctx.beginPath();
      ctx.rect(0, y, w, lane);
      ctx.clip();
      if (wf && side.waveformRate) {
        const rateBins = side.waveformRate;
        drawBands(ctx, wf, 0, w, 1, (x) => at(t0 + (x / w) * span) * rateBins, y + lane / 2, lane / 2 - 6, 0.9);
      } else {
        ctx.fillStyle = "#5b6577";
        ctx.font = "12px system-ui, sans-serif";
        ctx.fillText("Не проанализирован — волны нет", 10, y + lane / 2 + 4);
      }
      // Before the start and past the end of the file.
      ctx.fillStyle = "rgba(12,15,21,0.75)";
      const x0 = xAt(-pt / rate);
      if (x0 > 0) ctx.fillRect(0, y, x0, lane);
      const x1 = xAt((side.duration - pt) / rate);
      if (x1 < w) ctx.fillRect(x1, y, w - x1, lane);
      // Bars, and phrases taller and brighter.
      const g = gridOf(side);
      if (g) {
        ctx.fillStyle = "rgba(255,255,255,0.12)";
        const first = Math.ceil(beatAt(g, at(t0)) / 4);
        for (let b = first; b - first < 1000; b++) {
          const x = xAt((timeOf(g, b * 4) - pt) / rate);
          if (x > w) break;
          ctx.fillRect(Math.round(x), y + 2, 1, 6);
        }
      }
      const st = side.structure;
      if (st) {
        ctx.fillStyle = "rgba(255,255,255,0.38)";
        for (const p of st.phrases) {
          const x = xAt((p - pt) / rate);
          if (x >= -2 && x <= w) ctx.fillRect(Math.round(x), y + 2, 2, 14);
        }
        drawSections(ctx, st.parts, (t) => xAt((t - pt) / rate), y + lane - 4, 4, DECK_COLORS[k], w);
      }
      // Level through the mix: the outgoing one goes down, the other up.
      ctx.strokeStyle = DECK_COLORS[k];
      ctx.lineWidth = 2;
      ctx.beginPath();
      const top = y + 10;
      const bottom = y + lane - 6;
      if (k === 0) {
        ctx.moveTo(0, top);
        ctx.lineTo(xAt(0), top);
        ctx.lineTo(xAt(len), bottom);
        ctx.lineTo(w, bottom);
      } else {
        ctx.moveTo(0, bottom);
        ctx.lineTo(xAt(0), bottom);
        ctx.lineTo(xAt(len), top);
        ctx.lineTo(w, top);
      }
      ctx.stroke();
      ctx.restore();
    });
    ctx.fillStyle = "#2a3140";
    ctx.fillRect(0, lane, w, 1);
    ctx.fillStyle = "#ffd23d";
    ctx.fillRect(Math.round(xAt(0)), 0, 2, h);
  });

  if (error) {
    return (
      <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
        <div className="modal">
          <p className="error">{error}</p>
          <footer>
            <button className="small" onClick={onClose}>
              Закрыть
            </button>
          </footer>
        </div>
      </div>
    );
  }

  const secsPerPx = (el: HTMLElement) => (info ? (info.len + MARGIN * 2) / el.getBoundingClientRect().width : 0);
  const setPoint = (lane: 0 | 1, t: number) => {
    if (!info) return;
    const side = lane === 0 ? info.from : info.to;
    const v = Math.min(side.duration, Math.max(0, snap ? snapTo(side, t) : t));
    if (lane === 0) setOut(v);
    else setInn(v);
  };
  const nudge = (lane: 0 | 1, bars: number) => {
    if (!info) return;
    const g = gridOf(lane === 0 ? info.from : info.to);
    const t = lane === 0 ? outPt : inPt;
    setPoint(lane, g ? timeOf(g, beatAt(g, t) + bars * 4) : t + bars);
  };

  const save = async () => {
    try {
      await api.transitionSet(from, out, to, inn);
      notify("Переход сохранён");
      onClose();
    } catch (e) {
      setError(String(e));
    }
  };

  const advice = info?.advice ?? null;
  // Planned by phrases when the planner had A's bars to go by.
  const lenText = info
    ? info.mode === "cut"
      ? "без наложения"
      : advice?.bars != null
        ? `${barsLabel(advice.bars * 4)}${phrasesOn && info.from.structure ? " (по фразам)" : ""}`
        : `${info.len.toFixed(1)} с${info.mode === "smart" && info.from.grid ? ` (${Math.round(beatAt(gridOf(info.from)!, outPt + info.len) - beatAt(gridOf(info.from)!, outPt))} долей)` : ""}`
    : "";

  const sideRow = (lane: 0 | 1) => {
    const custom = lane === 0 ? out != null : inn != null;
    const pt = lane === 0 ? outPt : inPt;
    return (
      <div className="tr-side">
        <span className="tr-deck" style={{ color: DECK_COLORS[lane] }}>
          {lane === 0 ? "Уходит" : "Входит"}
        </span>
        <span className="tr-name" title={lane === 0 ? from : to}>
          {names[lane]}
        </span>
        <span className="tr-point">
          {lane === 0 ? "Mix out" : "Mix in"} {formatPoint(pt)}
          {!custom && <em> авто</em>}
        </span>
        <button className="small" onClick={() => nudge(lane, -1)} title="На такт раньше">
          −1 такт
        </button>
        <button className="small" onClick={() => nudge(lane, 1)} title="На такт позже">
          +1 такт
        </button>
        <button className="small" onClick={() => nudge(lane, -8)} title="На фразу (8 тактов) раньше">
          −1 фраза
        </button>
        <button className="small" onClick={() => nudge(lane, 8)} title="На фразу (8 тактов) позже">
          +1 фраза
        </button>
        <button className="small" disabled={!custom} onClick={() => (lane === 0 ? setOut(null) : setInn(null))} title="Пусть Automix решает сам">
          Авто
        </button>
      </div>
    );
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal wide transition-editor" onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <header>
          <h2>Переход</h2>
          <button className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        {sideRow(0)}
        <canvas
          ref={ref}
          className="tr-wave"
          onPointerDown={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            const lane = e.clientY - r.top < r.height / 2 ? 0 : 1;
            e.currentTarget.setPointerCapture(e.pointerId);
            drag.current = { lane, x: e.clientX, start: lane === 0 ? outPt : inPt };
          }}
          onPointerMove={(e) => {
            const d = drag.current;
            if (!d || !info) return;
            // Dragging a track to the left brings later music under the mix.
            const rate = d.lane === 0 ? 1 : rateIn(info, outPt, inPt);
            setPoint(d.lane, d.start - (e.clientX - d.x) * secsPerPx(e.currentTarget) * rate);
          }}
          onPointerUp={() => (drag.current = null)}
        />
        {sideRow(1)}
        {advice && <p className="tr-advice">{adviceText(advice, lockB)}</p>}
        <div className="poi-help">
          <span>
            Тяните волну, чтобы сдвинуть трек под отрезок сведения. {info ? `${MODE_LABEL[info.mode]}, ${lenText}` : ""} — вид и длина задаются в
            панели Automix.
          </span>
          <label className="check">
            <input type="checkbox" checked={snap} onChange={(e) => setSnap(e.target.checked)} />К долям
          </label>
        </div>
        <footer>
          <span className="tr-note">Точки сохраняются для трека: Mix out действует на все переходы из него, Mix in — на все переходы в него</span>
          <button className="small" onClick={onClose}>
            Отмена
          </button>
          <button className="small primary" onClick={save} disabled={!info}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}
