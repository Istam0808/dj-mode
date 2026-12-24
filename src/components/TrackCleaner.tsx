import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import {
  beatBefore,
  beatLen,
  describe,
  editAt,
  HIDES,
  labelFor,
  lengthAfter,
  make,
  moved,
  nearestBeat,
  sorted,
  span,
  TOOLS,
  toolOf,
  type Edit,
  type Grid,
  type Hide,
  type Tool,
} from "../lib/clean";
import { formatPoint, formatTime } from "../lib/format";
import { useCanvas } from "../lib/hooks";
import { pal } from "../lib/palette";
import { DECK_NAMES, shownDecks, trackPosition, useStore } from "../lib/store";
import type { CleanExported, CleanInfo, PoiInfo } from "../lib/types";
import { drawBands } from "./waveDraw";

/** How near an edge (px) a press takes the edge, not the zone. */
const EDGE = 6;

type Drag = { kind: "new"; from: number; to: number } | { kind: "edge"; i: number; side: "start" | "end" } | null;

/** A change to one edit. */
type Patch = { start?: number; end?: number; kind?: Tool; times?: number; how?: Hide };

/**
 * The track cleaner: mark stretches to cut out, play several times, or
 * censor (backwards, without the voice, silent). The file is not
 * touched: the edits are kept with the track, and "save as a new track"
 * makes a FLAC of the edited version.
 */
export function TrackCleaner({ path, onClose }: { path: string; onClose: () => void }) {
  const notify = useStore((s) => s.notify);
  const decks = useStore((s) => s.decks);
  const fourDecks = useStore((s) => s.fourDecks);
  const library = useStore((s) => s.library);
  const track = useMemo(() => library.tracks.find((t) => t.path === path), [library, path]);
  const [info, setInfo] = useState<PoiInfo | null>(null);
  const [clean, setClean] = useState<CleanInfo | null>(null);
  const [edits, setEdits] = useState<Edit[]>([]);
  const [sel, setSel] = useState(-1);
  const [tool, setTool] = useState<Tool>("censor");
  const [snap, setSnap] = useState(true);
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [label, setLabel] = useState<string | null>(null);
  const [done, setDone] = useState<CleanExported | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [, setTick] = useState(0);
  const wave = useRef<Uint8Array | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const deck = decks.findIndex((d) => d.meta?.path === path);

  const dur = info?.duration ?? 0;
  const grid: Grid = info?.grid ?? null;
  const beat = beatLen(grid);
  // The close view: where it starts and how much it shows (seconds).
  const [win, setWin] = useState({ start: 0, len: 16 });
  const view = useRef({ edits, sel, tool, info, win, deck, drag: null as Drag, hover: null as number | null });
  view.current = { ...view.current, edits, sel, tool, info, win, deck };

  useEffect(() => {
    let alive = true;
    Promise.all([api.poiGet(path), api.cleanGet(path)]).then(
      ([i, c]) => {
        if (!alive) return;
        setInfo(i);
        setClean(c);
        setEdits(sorted(c.edits));
        const b = beatLen(i.grid);
        setWin({ start: 0, len: Math.min(i.duration || 16, b ? b * 32 : 16) });
        if (i.waveformRate) api.trackWaveform(path).then((w) => alive && (wave.current = w), () => {});
      },
      (e) => setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [path]);

  // Keys (Delete, arrows, Escape) work from the start.
  useEffect(() => box.current?.focus(), []);

  // The deck clock, while the track is on a deck.
  useEffect(() => {
    if (deck < 0) return;
    const id = window.setInterval(() => setTick((t) => t + 1), 100);
    return () => window.clearInterval(id);
  }, [deck]);

  const pos = deck >= 0 ? trackPosition(deck) : null;
  const playing = deck >= 0 && !!useStore.getState().status?.decks[deck]?.playing;
  // Keep the playhead in the close view while it plays.
  useEffect(() => {
    if (pos == null || !playing || view.current.drag) return;
    if (pos < win.start || pos > win.start + win.len) setWin((w) => ({ ...w, start: clampStart(pos - w.len * 0.25, w.len) }));
  });

  const clampStart = (s: number, len: number) => Math.max(0, Math.min(s, Math.max(0, dur - len)));
  const snapTo = (t: number) => (snap ? nearestBeat(t, grid) : t);
  const change = (next: Edit[], select?: number) => {
    setEdits(next);
    setTouched(true);
    setDone(null);
    if (select !== undefined) setSel(select);
  };

  /** A new zone of the current tool at `t` (its usual length). */
  const add = (t: number, end: number | null = null) => {
    const start = snap ? (end == null ? beatBefore(t, grid) : nearestBeat(t, grid)) : t;
    const e = make(tool, start, end == null ? null : snapTo(end), edits, grid, dur);
    if (!e) {
      setError("Тут уже есть правка или до конца трека слишком мало");
      return;
    }
    setError(null);
    const next = sorted([...edits, e]);
    change(next, next.indexOf(e));
  };

  const remove = (i: number) => {
    if (i < 0) return;
    change(
      edits.filter((_, k) => k !== i),
      -1,
    );
  };

  const patch = (i: number, p: Patch) => {
    const e = edits[i];
    let n: Edit;
    const kind = p.kind ?? e.kind;
    const base = { start: p.start ?? e.start, end: p.end ?? e.end };
    if (kind === "cut") n = { ...base, kind };
    else if (kind === "repeat") n = { ...base, kind, times: p.times ?? (e.kind === "repeat" ? e.times : 2) };
    else n = { ...base, kind, how: p.how ?? (e.kind === "censor" ? e.how : "reverse") };
    const placed = moved(edits, i, n.start, n.end, dur);
    if (!placed) return;
    placed[i] = { ...n, start: placed[i].start, end: placed[i].end };
    change(placed, i);
  };

  /** Move the selected zone by `d` seconds, keeping its length. */
  const nudge = (d: number) => {
    const e = edits[sel];
    if (!e) return;
    const placed = moved(edits, sel, e.start + d, e.end + d, dur);
    if (placed && Math.abs(placed[sel].end - placed[sel].start - (e.end - e.start)) < 1e-6) change(placed, sel);
  };

  const step = beat ?? 0.1;

  // --------------------------------------------------------- drawing --

  const paintZones = (ctx: CanvasRenderingContext2D, xAt: (t: number) => number, top: number, h: number, labels: boolean) => {
    const { edits, sel } = view.current;
    edits.forEach((e, i) => {
      const a = xAt(e.start);
      const b = xAt(e.end);
      const color = toolOf(e.kind).color;
      ctx.globalAlpha = i === sel ? 0.42 : 0.26;
      ctx.fillStyle = color;
      ctx.fillRect(a, top, Math.max(2, b - a), h);
      ctx.globalAlpha = 1;
      ctx.fillRect(a, top, Math.max(1, Math.min(2, b - a)), h);
      ctx.fillRect(b - 1, top, 1, h);
      if (i === sel) {
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.5;
        ctx.strokeRect(a + 0.75, top + 0.75, Math.max(2, b - a) - 1.5, h - 1.5);
      }
      if (labels && b - a > 26) {
        ctx.fillStyle = pal.light ? pal.ink : color;
        ctx.font = "bold 10px system-ui, sans-serif";
        const tag = e.kind === "cut" ? "✂" : e.kind === "repeat" ? `×${e.times}` : e.how === "reverse" ? "◀" : e.how === "voice" ? "♪̸" : "∅";
        ctx.fillText(tag, a + 4, top + 12);
      }
    });
  };

  const overview = useCanvas((ctx, w, h) => {
    const { info, win, deck } = view.current;
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    if (!info || info.duration <= 0) return;
    const d = info.duration;
    const xAt = (t: number) => (t / d) * w;
    const wf = wave.current;
    if (wf) drawBands(ctx, wf, 0, w, 1, (x) => (x / w) * (wf.length / 4), h / 2, h / 2 - 3, 0.7);
    paintZones(ctx, xAt, 0, h, false);
    // The close view's stretch.
    ctx.strokeStyle = pal.inkA[75];
    ctx.lineWidth = 1;
    ctx.strokeRect(Math.round(xAt(win.start)) + 0.5, 0.5, Math.max(3, xAt(win.len)) - 1, h - 1);
    if (deck >= 0) {
      ctx.fillStyle = pal.ink;
      ctx.fillRect(Math.round(xAt(trackPosition(deck))), 0, 1, h);
    }
  });

  const detail = useCanvas((ctx, w, h) => {
    const { info, win, deck, drag, hover, tool } = view.current;
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    if (!info || info.duration <= 0) return;
    const xAt = (t: number) => ((t - win.start) / win.len) * w;
    const wf = wave.current;
    if (wf && info.waveformRate) {
      const rate = info.waveformRate;
      drawBands(ctx, wf, 0, w, 1, (x) => (win.start + (x / w) * win.len) * rate, h / 2 + 4, h / 2 - 10, 0.9);
    } else {
      ctx.fillStyle = pal.waveLine;
      ctx.fillRect(0, h / 2 + 4, w, 1);
    }
    // Beats and bars.
    const b = beatLen(info.grid);
    if (info.grid && b && w / (win.len / b) > 5) {
      const first = Math.ceil((win.start - info.grid[1]) / b);
      for (let n = first; ; n++) {
        const t = info.grid[1] + n * b;
        if (t > win.start + win.len) break;
        const bar = ((n % 4) + 4) % 4 === 0;
        ctx.fillStyle = bar ? pal.inkA[22] : pal.inkA[7];
        ctx.fillRect(Math.round(xAt(t)), 14, 1, h - 14);
        if (bar) {
          ctx.fillStyle = pal.inkA[40];
          ctx.font = "10px var(--font-num), monospace";
          ctx.fillText(String(Math.floor(n / 4) + 1), Math.round(xAt(t)) + 3, 10);
        }
      }
    }
    paintZones(ctx, xAt, 14, h - 14, true);
    if (drag?.kind === "new") {
      const a = xAt(Math.min(drag.from, drag.to));
      const z = xAt(Math.max(drag.from, drag.to));
      ctx.globalAlpha = 0.35;
      ctx.fillStyle = toolOf(tool).color;
      ctx.fillRect(a, 14, Math.max(1, z - a), h - 14);
      ctx.globalAlpha = 1;
    }
    if (hover != null && !drag) {
      ctx.fillStyle = pal.inkA[45];
      ctx.fillRect(Math.round(hover), 14, 1, h - 14);
    }
    if (deck >= 0) {
      const x = Math.round(xAt(trackPosition(deck)));
      ctx.fillStyle = pal.ink;
      ctx.fillRect(x - 1, 0, 2, h);
    }
  });

  // ------------------------------------------------------- pointer --

  const timeAt = (e: React.PointerEvent | React.WheelEvent, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    return win.start + ((e.clientX - r.left) / r.width) * win.len;
  };
  const pxPerSec = (el: HTMLElement) => el.getBoundingClientRect().width / win.len;

  const onDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (dur <= 0 || clean?.whyNot) return;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const t = timeAt(e, el);
    const px = pxPerSec(el);
    // An edge of a zone: drag it.
    for (let i = 0; i < edits.length; i++) {
      const near = Math.abs((t - edits[i].start) * px) < EDGE ? "start" : Math.abs((t - edits[i].end) * px) < EDGE ? "end" : null;
      if (near) {
        view.current.drag = { kind: "edge", i, side: near };
        setSel(i);
        return;
      }
    }
    const i = editAt(edits, t);
    if (i >= 0) {
      setSel(i);
      return;
    }
    view.current.drag = { kind: "new", from: t, to: t };
  };

  const onMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const el = e.currentTarget;
    const r = el.getBoundingClientRect();
    view.current.hover = e.clientX - r.left;
    const drag = view.current.drag;
    if (!drag) return;
    const t = Math.max(0, Math.min(dur, timeAt(e, el)));
    if (drag.kind === "new") view.current.drag = { ...drag, to: t };
    if (drag.kind === "edge") {
      const z = edits[drag.i];
      const at = snapTo(t);
      if (drag.side === "start" && at < z.end) patch(drag.i, { start: at });
      if (drag.side === "end" && at > z.start) patch(drag.i, { end: at });
    }
  };

  const onUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = view.current.drag;
    view.current.drag = null;
    if (drag?.kind !== "new") return;
    const far = Math.abs(drag.to - drag.from) * pxPerSec(e.currentTarget) > 4;
    if (far) add(Math.min(drag.from, drag.to), Math.max(drag.from, drag.to));
    else add(drag.from);
  };

  const onWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    if (dur <= 0) return;
    const el = e.currentTarget;
    if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
      setWin((w) => ({ ...w, start: clampStart(w.start + (e.deltaX / el.clientWidth) * w.len, w.len) }));
      return;
    }
    const t = timeAt(e, el);
    const f = Math.exp(e.deltaY * 0.002);
    setWin((w) => {
      const len = Math.max(2, Math.min(dur, w.len * f));
      return { len, start: clampStart(t - ((t - w.start) / w.len) * len, len) };
    });
  };

  const zoom = (f: number) =>
    setWin((w) => {
      const len = Math.max(2, Math.min(dur, w.len * f));
      const mid = w.start + w.len / 2;
      return { len, start: clampStart(mid - len / 2, len) };
    });

  const show = (t: number) => setWin((w) => ({ ...w, start: clampStart(t - w.len * 0.3, w.len) }));

  // ---------------------------------------------------------- saving --

  const save = async (quiet = false) => {
    try {
      const kept = await api.cleanSave(path, edits);
      setEdits(sorted(kept));
      setTouched(false);
      if (!quiet) notify(kept.length ? "Правки сохранены" : "Правки убраны");
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    }
  };

  const exportNew = async () => {
    if (!(await save(true))) return;
    setBusy(true);
    setError(null);
    try {
      const out = await api.cleanExport(path, edits, label ?? labelFor(edits));
      setDone(out);
      notify(`Новый трек в библиотеке: ${out.title}`);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  // A stray click or Escape does not throw edits away: then only the
  // buttons close.
  const leave = () => !busy && !touched && onClose();
  const quit = () => !busy && onClose();

  const onKey = (e: React.KeyboardEvent) => {
    const typing = (e.target as HTMLElement).closest("input, select, textarea");
    if (e.key === "Escape") leave();
    else if (typing) return;
    else if ((e.key === "Delete" || e.key === "Backspace") && sel >= 0) remove(sel);
    else if (e.key === "ArrowLeft" && sel >= 0) nudge(-step);
    else if (e.key === "ArrowRight" && sel >= 0) nudge(step);
    else return;
    e.preventDefault();
  };

  const z = edits[sel];
  const after = lengthAfter(edits, dur);
  const loaders = shownDecks(fourDecks);
  const blocked = clean?.whyNot ?? null;
  const voiceUsed = edits.some((e) => e.kind === "censor" && e.how === "voice");

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && leave()}>
      <div className="modal wide cleaner" ref={box} tabIndex={-1} onKeyDown={onKey}>
        <header>
          <h2>Очистка трека</h2>
          <button className="icon-btn" onClick={quit} title={touched ? "Закрыть без сохранения" : "Закрыть"}>
            ×
          </button>
        </header>
        <div className="tag-file" title={path}>
          {track ? `${track.artist ? `${track.artist} — ` : ""}${track.title}` : path}
        </div>

        {blocked ? (
          <p className="cl-blocked">{blocked}</p>
        ) : (
          <>
            <div className="cl-tools">
              <div className="cl-seg" role="radiogroup" aria-label="Что отмечать">
                {TOOLS.map((t) => (
                  <button
                    key={t.tool}
                    role="radio"
                    aria-checked={tool === t.tool}
                    className={tool === t.tool ? "on" : ""}
                    style={{ "--c": t.color } as React.CSSProperties}
                    onClick={() => setTool(t.tool)}
                    title={`Щелчок по волне — ${t.label.toLowerCase()} ${beat ? `${t.beats} ${t.beats === 1 ? "долю" : "доли"}` : ""}; можно протянуть`}
                  >
                    <i />
                    {t.label}
                  </button>
                ))}
              </div>
              <label className="check">
                <input type="checkbox" checked={snap} disabled={!grid} onChange={(e) => setSnap(e.target.checked)} />
                К долям{grid ? "" : " (нет сетки)"}
              </label>
              <span className="spacer" />
              <button className="small" onClick={() => zoom(1.5)} title="Показать больше">
                −
              </button>
              <button className="small" onClick={() => zoom(1 / 1.5)} title="Крупнее">
                +
              </button>
            </div>

            <canvas
              ref={overview}
              className="cl-overview"
              onPointerDown={(e) => {
                const el = e.currentTarget;
                el.setPointerCapture(e.pointerId);
                const r = el.getBoundingClientRect();
                setWin((w) => ({ ...w, start: clampStart(((e.clientX - r.left) / r.width) * dur - w.len / 2, w.len) }));
              }}
              onPointerMove={(e) => {
                if (!(e.buttons & 1)) return;
                const r = e.currentTarget.getBoundingClientRect();
                setWin((w) => ({ ...w, start: clampStart(((e.clientX - r.left) / r.width) * dur - w.len / 2, w.len) }));
              }}
            />
            <canvas
              ref={detail}
              className="cl-wave"
              aria-label="Волна трека: щелчок ставит правку, края зон тянутся"
              onPointerDown={onDown}
              onPointerMove={onMove}
              onPointerUp={onUp}
              onPointerCancel={() => (view.current.drag = null)}
              onPointerLeave={() => (view.current.hover = null)}
              onWheel={onWheel}
            />

            <div className="ly-transport cl-transport">
              {deck >= 0 ? (
                <>
                  <span className="ly-deck">Дека {DECK_NAMES[deck]}</span>
                  <button className="small" onClick={() => api.deck(deck, { type: "togglePlay" })}>
                    {playing ? "❚❚ Пауза" : "▶ Играть"}
                  </button>
                  <span className="ly-clock">{formatTime(pos ?? 0, true)}</span>
                  <button className="small" disabled={!z} onClick={() => z && api.deck(deck, { type: "seek", value: Math.max(0, z.start - 2) })} title="Встать за 2 секунды до выбранной правки">
                    ⟲ К правке
                  </button>
                  <span className="spacer" />
                  <button className="small primary" onClick={() => pos != null && add(pos)} title="Поставить правку там, где сейчас играет">
                    Отметить здесь
                  </button>
                </>
              ) : (
                <>
                  <span className="ly-deck-none">Чтобы послушать и отмечать на ходу, загрузите трек на деку:</span>
                  {loaders.map((i) => (
                    <button key={i} className="small" onClick={() => useStore.getState().loadTrack(i, path)}>
                      {DECK_NAMES[i]}
                    </button>
                  ))}
                </>
              )}
            </div>

            <div className="cl-cols">
              <div className="cl-list">
                <h3>Правки</h3>
                {edits.length === 0 ? (
                  <p className="cl-empty">
                    Выберите, что делать, и щёлкните по волне. Цензура: кусок играет задом наперёд, без голоса или тишиной. Вырезать: кусок
                    уходит. Повторить: кусок играет несколько раз.
                  </p>
                ) : (
                  edits.map((e, i) => (
                    <div
                      key={`${e.start}-${i}`}
                      className={`cl-row ${i === sel ? "on" : ""}`}
                      onPointerDown={() => {
                        setSel(i);
                        if (e.start < win.start || e.end > win.start + win.len) show(e.start);
                      }}
                    >
                      <span className="poi-dot" style={{ background: toolOf(e.kind).color, borderColor: toolOf(e.kind).color }} />
                      <span className="cl-at">{formatPoint(e.start)}</span>
                      <span className="cl-what">{describe(e, grid)}</span>
                      <button className="icon-btn" title="Убрать правку" onClick={() => remove(i)}>
                        ×
                      </button>
                    </div>
                  ))
                )}
              </div>
              <div className="cl-sel">
                <h3>Выбранная</h3>
                {z ? (
                  <>
                    <div className="cl-seg compact">
                      {TOOLS.map((t) => (
                        <button
                          key={t.tool}
                          className={z.kind === t.tool ? "on" : ""}
                          style={{ "--c": t.color } as React.CSSProperties}
                          onClick={() => patch(sel, { kind: t.tool })}
                        >
                          <i />
                          {t.label}
                        </button>
                      ))}
                    </div>
                    <div className="cl-line">
                      <span>Начало</span>
                      <b>{formatPoint(z.start)}</b>
                      <button className="small" onClick={() => nudge(-step)} title={beat ? "На долю раньше (←)" : "Раньше (←)"}>
                        ←
                      </button>
                      <button className="small" onClick={() => nudge(step)} title={beat ? "На долю позже (→)" : "Позже (→)"}>
                        →
                      </button>
                    </div>
                    <div className="cl-line">
                      <span>Длина</span>
                      <b>{span(z, grid)}</b>
                      <button className="small" disabled={z.end - z.start <= step + 1e-6} onClick={() => patch(sel, { end: z.end - step })}>
                        −
                      </button>
                      <button className="small" onClick={() => patch(sel, { end: Math.min(dur, z.end + step) })}>
                        +
                      </button>
                    </div>
                    {z.kind === "censor" && (
                      <div className="cl-hides">
                        {HIDES.map((h) => (
                          <label key={h.how} className="check" title={h.help}>
                            <input type="radio" name="hide" checked={z.how === h.how} onChange={() => patch(sel, { how: h.how })} />
                            {h.label}
                          </label>
                        ))}
                      </div>
                    )}
                    {z.kind === "repeat" && (
                      <div className="cl-line">
                        <span>Сколько раз</span>
                        <select className="poi-len" value={z.times} onChange={(e) => patch(sel, { times: Number(e.target.value) })}>
                          {Array.from({ length: 15 }, (_, k) => k + 2).map((n) => (
                            <option key={n} value={n}>
                              ×{n}
                            </option>
                          ))}
                        </select>
                      </div>
                    )}
                    <button className="small danger" onClick={() => remove(sel)}>
                      Убрать правку
                    </button>
                  </>
                ) : (
                  <p className="cl-empty">Щёлкните по правке на волне или в списке. Края зоны можно тянуть мышью; Delete убирает, ← → двигают.</p>
                )}
              </div>
            </div>

            <div className="cl-sum">
              <span>
                Длина: {formatTime(dur)} → <b>{formatTime(after)}</b>
              </span>
              <div className="cl-label" title="Что будет в скобках после названия нового трека">
                <span>Новый трек: {track?.title || "трек"} (</span>
                <input
                  className="text-input"
                  aria-label="Пометка в названии"
                  value={label ?? labelFor(edits)}
                  maxLength={40}
                  onChange={(e) => setLabel(e.target.value)}
                />
                <span>)</span>
              </div>
            </div>
            {voiceUsed && <small className="cl-note">«Без голоса» делит кусок на стемы при сохранении: это займёт несколько секунд на каждую правку.</small>}
            {done && (
              <div className="cl-done">
                <span>
                  Готово: <b>{done.title}</b>, {formatTime(done.length)}. Лежит в «{clean?.folder}» и уже в библиотеке.
                </span>
                {loaders.map((i) => (
                  <button key={i} className="small" onClick={() => useStore.getState().loadTrack(i, done.path)}>
                    На деку {DECK_NAMES[i]}
                  </button>
                ))}
              </div>
            )}
          </>
        )}

        {error && <p className="error">{error}</p>}
        <footer>
          <button className="small" onClick={quit} disabled={busy}>
            {touched ? "Отмена" : "Закрыть"}
          </button>
          {!blocked && (
            <>
              <button className="small" onClick={() => save().then((ok) => ok && onClose())} disabled={busy || !info}>
                Сохранить правки
              </button>
              <button className="small primary" onClick={exportNew} disabled={busy || !info || edits.length === 0}>
                {busy ? "Собираю…" : "Сохранить как новый трек"}
              </button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
