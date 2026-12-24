import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { formatPoint, parseTime } from "../lib/format";
import { useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";
import { useStore } from "../lib/store";
import type { CueLabel, Poi, PoiInfo } from "../lib/types";
import { drawBands, HOT_CUE_COLORS, hotCueColor, hotCueName, ON_DATA } from "./waveDraw";

/** Which point a click on the waveform places. */
type Slot = { kind: "cue" } | { kind: "hot"; i: number } | { kind: "loop"; i: number } | { kind: "mixIn" } | { kind: "mixOut" };

/** The points of the mix, coloured like hot cues. */
const MIX_IN = "#35e0d0";
const MIX_OUT = "#ff5bd1";

const sameSlot = (a: Slot, b: Slot) => a.kind === b.kind && (a as { i?: number }).i === (b as { i?: number }).i;

/** Place cue, hot cues, saved loops and automix points on a track. */
export function PoiEditor({ path, onClose }: { path: string; onClose: () => void }) {
  const notify = useStore((s) => s.notify);
  const track = useStore((s) => s.library.tracks.find((t) => t.path === path));
  const [info, setInfo] = useState<PoiInfo | null>(null);
  const [poi, setPoi] = useState<Poi | null>(null);
  const [slot, setSlot] = useState<Slot>({ kind: "hot", i: 0 });
  const [snap, setSnap] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const wave = useRef<Uint8Array | null>(null);
  // The canvas draws every frame from these, without re-rendering React.
  const view = useRef({ poi, slot, info, hover: null as number | null });
  view.current = { ...view.current, poi, slot, info };

  useEffect(() => {
    let alive = true;
    api.poiGet(path).then(
      (i) => {
        if (!alive) return;
        setInfo(i);
        setPoi(i.poi);
        if (i.waveformRate) api.trackWaveform(path).then((w) => alive && (wave.current = w), () => {});
      },
      (e) => setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [path]);

  const dur = info?.duration ?? 0;
  const beat = info?.grid ? 60 / info.grid[0] : null;
  const snapTime = (t: number) => {
    if (!snap || !info?.grid || !beat) return t;
    const fb = info.grid[1];
    return Math.max(0, fb + Math.round((t - fb) / beat) * beat);
  };

  /** Put the selected point at `t`. Loops keep their length. */
  const place = (t: number) => {
    if (!poi || dur <= 0) return;
    t = Math.min(dur, Math.max(0, snapTime(t)));
    const next = { ...poi, hotCues: [...poi.hotCues], savedLoops: [...poi.savedLoops] };
    switch (slot.kind) {
      case "cue":
        next.cue = t;
        break;
      case "hot":
        next.hotCues[slot.i] = t;
        break;
      case "loop": {
        const old = poi.savedLoops[slot.i];
        const len = old ? old[1] - old[0] : beat ? beat * 4 : 2;
        next.savedLoops[slot.i] = [t, Math.min(dur, t + len)];
        break;
      }
      case "mixIn":
        next.mixIn = t;
        break;
      case "mixOut":
        next.mixOut = t;
        break;
    }
    setPoi(next);
  };

  const ref = useCanvas((ctx, w, h) => {
    const { poi, slot, info, hover } = view.current;
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    if (!info || !poi || info.duration <= 0) return;
    const d = info.duration;
    const xAt = (t: number) => (t / d) * w;
    const wf = wave.current;
    if (wf) {
      const bins = wf.length / 4;
      drawBands(ctx, wf, 0, w, 1, (x) => (x / w) * bins, h / 2 + 6, h / 2 - 10, 0.85);
    } else {
      ctx.fillStyle = pal.waveLine;
      ctx.fillRect(0, h / 2 + 6, w, 1);
    }
    // Bars, faintly, when there is a grid.
    if (info.grid) {
      const bar = (60 / info.grid[0]) * 4;
      if (w / (d / bar) > 3) {
        ctx.fillStyle = pal.inkA[6];
        for (let t = info.grid[1] % bar; t < d; t += bar) ctx.fillRect(Math.round(xAt(t)), 12, 1, h - 12);
      }
    }
    poi.savedLoops.forEach((l, i) => {
      if (!l) return;
      const a = xAt(l[0]);
      const sel = slot.kind === "loop" && slot.i === i;
      ctx.fillStyle = sel ? pal.greenA[40] : pal.greenA[20];
      ctx.fillRect(a, 12, Math.max(2, xAt(l[1]) - a), h - 12);
      ctx.fillStyle = pal.green;
      ctx.font = "10px var(--font-num), monospace";
      ctx.fillText(`L${i + 1}`, a + 2, 22);
    });
    const flag = (t: number, color: string, label: string, selected: boolean, text = ON_DATA) => {
      const x = Math.round(xAt(t));
      ctx.fillStyle = color;
      ctx.fillRect(x - (selected ? 1 : 0), 0, selected ? 3 : 1, h);
      ctx.fillRect(x, 0, 14, 11);
      ctx.fillStyle = text;
      ctx.font = "bold 9px system-ui, sans-serif";
      ctx.fillText(label, x + 2, 9);
    };
    if (poi.mixIn != null) flag(poi.mixIn, MIX_IN, "IN", slot.kind === "mixIn");
    if (poi.mixOut != null) flag(poi.mixOut, MIX_OUT, "OUT", slot.kind === "mixOut");
    if (poi.cue != null) flag(poi.cue, pal.ink, "C", slot.kind === "cue", pal.waveBg);
    poi.hotCues.forEach((t, i) => t != null && flag(t, hotCueColor(poi.hotLabels, i), String(i + 1), slot.kind === "hot" && slot.i === i));
    if (hover != null) {
      ctx.fillStyle = pal.inkA[50];
      ctx.fillRect(Math.round(hover), 12, 1, h - 12);
    }
  });

  const timeAt = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return ((e.clientX - r.left) / r.width) * dur;
  };

  const save = async () => {
    if (!poi) return;
    try {
      await api.poiSet(path, poi);
      notify("Точки сохранены");
      onClose();
    } catch (e) {
      setError(String(e));
    }
  };

  const set = (patch: Partial<Poi>) => poi && setPoi({ ...poi, ...patch });
  /** Change hot cue `i`'s name or colour (`null` patch: forget both). */
  const setLabel = (i: number, patch: Partial<CueLabel> | null) => {
    if (!poi) return;
    const hotLabels = poi.hotCues.map((_, k) => poi.hotLabels?.[k] ?? {});
    hotLabels[i] = patch ? { ...hotLabels[i], ...patch } : {};
    set({ hotLabels });
  };
  const row = (s: Slot, label: string, color: string, value: number | null, onTime: (t: number | null) => void, extra?: React.ReactNode) => (
    <div key={`${s.kind}${(s as { i?: number }).i ?? ""}`} className={`poi-row ${sameSlot(s, slot) ? "on" : ""}`} onPointerDown={() => setSlot(s)}>
      <span className="poi-dot" style={{ background: value == null ? "transparent" : color, borderColor: color }} />
      <span className={`poi-name ${s.kind === "hot" ? "grow" : ""}`} title={label}>
        {label}
      </span>
      <TimeBox value={value} max={dur} onChange={onTime} />
      {extra}
      <button className="icon-btn" title="Убрать" disabled={value == null} onClick={() => onTime(null)}>
        ×
      </button>
    </div>
  );

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal wide poi-editor" onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <header>
          <h2>Точки трека</h2>
          <button className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        <div className="tag-file" title={path}>
          {track ? `${track.artist ? `${track.artist} — ` : ""}${track.title}` : path}
        </div>

        <canvas
          ref={ref}
          className="poi-wave"
          onPointerDown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
            place(timeAt(e));
          }}
          onPointerMove={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            view.current.hover = e.clientX - r.left;
            if (e.buttons & 1) place(timeAt(e));
          }}
          onPointerLeave={() => (view.current.hover = null)}
        />
        <div className="poi-help">
          <span>Выберите точку в списке и щёлкните по волне (можно тянуть).</span>
          <label className="check">
            <input type="checkbox" checked={snap} disabled={!info?.grid} onChange={(e) => setSnap(e.target.checked)} />
            К долям{info?.grid ? "" : " (нет сетки)"}
          </label>
        </div>

        {poi && (
          <div className="poi-cols">
            <div>
              <h3>Hot cues</h3>
              {poi.hotCues.map((t, i) => {
                const name = t != null ? hotCueName(poi.hotLabels, i) : "";
                return row({ kind: "hot", i }, name ? `${i + 1} · ${name}` : String(i + 1), hotCueColor(poi.hotLabels, i), t, (v) => {
                  const hotCues = [...poi.hotCues];
                  hotCues[i] = v;
                  // A cue taken away takes its name and colour.
                  const hotLabels = poi.hotCues.map((_, k) => (k === i && v == null ? {} : (poi.hotLabels?.[k] ?? {})));
                  set({ hotCues, hotLabels });
                });
              })}
              {slot.kind === "hot" && <LabelBox i={slot.i} label={poi.hotLabels?.[slot.i] ?? {}} placed={poi.hotCues[slot.i] != null} onChange={(p) => setLabel(slot.i, p)} />}
            </div>
            <div>
              <h3>Петли</h3>
              {poi.savedLoops.map((l, i) =>
                row(
                  { kind: "loop", i },
                  `L${i + 1}`,
                  "var(--green)",
                  l?.[0] ?? null,
                  (v) => {
                    const savedLoops = [...poi.savedLoops];
                    const len = l ? l[1] - l[0] : beat ? beat * 4 : 2;
                    savedLoops[i] = v == null ? null : [v, Math.min(dur, v + len)];
                    set({ savedLoops });
                  },
                  <LoopLength
                    loop={l}
                    beat={beat}
                    onChange={(end) => {
                      const savedLoops = [...poi.savedLoops];
                      if (l && end > l[0]) savedLoops[i] = [l[0], Math.min(dur, end)];
                      set({ savedLoops });
                    }}
                  />,
                ),
              )}
            </div>
            <div>
              <h3>Загрузка и Automix</h3>
              {row({ kind: "cue" }, "Cue", "var(--ink)", poi.cue, (v) => set({ cue: v }))}
              {row({ kind: "mixIn" }, "Mix in", MIX_IN, poi.mixIn, (v) => set({ mixIn: v }))}
              {row({ kind: "mixOut" }, "Mix out", MIX_OUT, poi.mixOut, (v) => set({ mixOut: v }))}
              <small className="poi-note">
                Cue — где трек встаёт при загрузке. Mix in и Mix out — откуда Automix вводит трек и где начинает уводить его.
              </small>
            </div>
          </div>
        )}

        {error && <p className="error">{error}</p>}
        <footer>
          <button className="small" onClick={onClose}>
            Отмена
          </button>
          <button className="small primary" onClick={save} disabled={!poi}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}

/** The name and colour of the hot cue picked in the list. */
function LabelBox({ i, label, placed, onChange }: { i: number; label: CueLabel; placed: boolean; onChange: (p: Partial<CueLabel>) => void }) {
  const own = label.color && !HOT_CUE_COLORS.includes(label.color) ? label.color : null;
  return (
    <div className="poi-label">
      <input
        className="text-input"
        value={placed ? (label.name ?? "") : ""}
        maxLength={32}
        disabled={!placed}
        placeholder={placed ? `Имя хот-кью ${i + 1}` : `Хот-кью ${i + 1} не поставлен`}
        onChange={(e) => onChange({ name: e.target.value })}
      />
      <div className="swatches small">
        <button
          className={`swatch ${label.color ? "" : "on"}`}
          style={{ background: HOT_CUE_COLORS[i] }}
          disabled={!placed}
          title="Цвет пэда"
          onClick={() => onChange({ color: null })}
        />
        {own && <button className="swatch on" style={{ background: own }} disabled={!placed} title={`Свой цвет ${own}`} />}
        {HOT_CUE_COLORS.filter((c) => c !== HOT_CUE_COLORS[i]).map((c) => (
          <button key={c} className={`swatch ${label.color === c ? "on" : ""}`} style={{ background: c }} disabled={!placed} onClick={() => onChange({ color: c })} />
        ))}
      </div>
    </div>
  );
}

/** A time field that keeps what is typed until it reads as a time. */
function TimeBox({ value, max, onChange }: { value: number | null; max: number; onChange: (t: number | null) => void }) {
  const [text, setText] = useState<string | null>(null);
  const shown = text ?? (value == null ? "" : formatPoint(value));
  const commit = () => {
    if (text == null) return;
    const t = text.trim() === "" ? null : parseTime(text);
    if (text.trim() === "") onChange(null);
    else if (t != null && (max <= 0 || t <= max)) onChange(t);
    setText(null);
  };
  return (
    <input
      className={`text-input poi-time ${text != null && text.trim() !== "" && parseTime(text) == null ? "bad" : ""}`}
      value={shown}
      placeholder="—"
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && (e.currentTarget as HTMLInputElement).blur()}
    />
  );
}

const LOOP_BEATS = [1, 2, 4, 8, 16, 32];

/** A saved loop's length, in beats when the track has a grid. */
function LoopLength({ loop, beat, onChange }: { loop: [number, number] | null; beat: number | null; onChange: (end: number) => void }) {
  if (!loop) return <span className="poi-len" />;
  const len = loop[1] - loop[0];
  if (!beat) return <span className="poi-len">{len.toFixed(2)} с</span>;
  const beats = len / beat;
  const near = LOOP_BEATS.find((b) => Math.abs(b - beats) < 0.02);
  return (
    <select className="poi-len" value={near ?? ""} onChange={(e) => onChange(loop[0] + Number(e.target.value) * beat)}>
      {near == null && <option value="">{beats.toFixed(2)}</option>}
      {LOOP_BEATS.map((b) => (
        <option key={b} value={b}>
          {b} {b === 1 ? "доля" : b < 5 ? "доли" : "долей"}
        </option>
      ))}
    </select>
  );
}
