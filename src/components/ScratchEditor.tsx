// The scratch editor: where the record is over the beats of the pattern, a
// lane for the fader under it, and a deck to listen on. The maths is in
// lib/scratch.ts.
import { useEffect, useRef, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { useAnimationFrame, useEscape } from "../lib/hooks";
import {
  addNode,
  blank,
  cells,
  check,
  closedAt,
  CURVES,
  cycleCurve,
  freeName,
  length,
  LENGTHS,
  type Listening,
  moveNode,
  muteStroke,
  NAME_MAX,
  nodes,
  openSpans,
  reachOf,
  removeNode,
  samePattern,
  sameShape,
  setClosed,
  setCurve,
  setLength,
  spanOf,
  stillListening,
  strokeAt,
  strokeMuted,
  svgPath,
  TRY_RUN,
} from "../lib/scratch";
import { deckNow, setScratch, useScratch } from "../lib/scratchStore";
import { DECK_COLORS, DECK_NAMES, live, shownDecks, useStore } from "../lib/store";
import type { ScratchPattern, ScratchView } from "../lib/types";

const TITLE = "Редактор скретчей";
/** Heights of the graph and of the fader's lane, and room for a dot at the edge:
 * above and below, and at the sides. */
const GRAPH = 200;
const LANE = 26;
const EDGE = 8;
const SIDE = 7;
/** How near to a point counts as on it, px. */
const NEAR = 11;

const bare = ({ id, name, strokes, closed }: ScratchPattern) => ({ id, name, strokes, closed });

export function ScratchEditor() {
  const edit = useScratch((s) => s.edit);
  const view = useScratch((s) => s.view);
  return edit && view ? <Editor start={edit} view={view} /> : null;
}

function Editor({ start, view }: { start: { id: string | null; pad: number | null; deck: number }; view: ScratchView }) {
  const fresh = (): ScratchPattern => ({ id: "", name: freeName("Мой", view.patterns.map((p) => p.name)), builtIn: false, ...blank() });
  const [draft, setDraft] = useState(() => view.patterns.find((p) => p.id === start.id) ?? fresh());
  /** As it was opened or saved last. */
  const [base, setBase] = useState(draft);
  const [stroke, setStroke] = useState(0);
  const [deck, setDeck] = useState(start.deck);
  const [listening, setListening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const four = useStore((s) => s.fourDecks);
  const loaded = useStore((s) => s.status?.decks[deck]?.loaded ?? false);
  const audible = useStore((s) => (s.status?.decks[deck]?.outGain ?? 0) > 0.05);
  const pfl = useStore((s) => s.status?.decks[deck]?.pfl ?? false);
  const box = useRef<HTMLDivElement>(null);
  const head = useRef<HTMLDivElement>(null);
  useEffect(() => box.current?.focus(), []);

  const locked = draft.builtIn;
  const dirty = !locked && !samePattern(draft, base);
  const total = length(draft);
  const k = Math.min(stroke, draft.strokes.length - 1);

  // ------------------------------------------------------- listening --
  /** What it plays, as far as the engine says. */
  const plays = useRef<Listening | null>(null);
  /** The deck last told to play, and the pattern it was given. */
  const told = useRef<{ deck: number; pattern: ScratchPattern } | null>(null);
  const play = (on: number, p: ScratchPattern) => {
    plays.current = { deck: on, since: performance.now(), first: deckNow(on)?.scratch?.id ?? null, heard: false };
    told.current = { deck: on, pattern: p };
    setListening(true);
    api.scratchTry(on, bare(p)).catch((e) => {
      plays.current = null;
      setListening(false);
      setError(String(e));
    });
  };
  const stop = () => {
    const on = told.current?.deck;
    const l = plays.current;
    plays.current = told.current = null;
    if (on == null) return;
    // At once, not after the pass (it may be 16 beats long): also the run it
    // has yet to take the place of, or it would still begin. But a pad
    // pressed since then plays on. Let go of in any case: a pattern taken
    // for ended may have started after all.
    const run = deckNow(on)?.scratch?.id ?? null;
    (run === TRY_RUN || (l && (run == null || run === l.first)) ? api.scratchStop(on) : api.scratchTry(on, null)).catch(console.warn);
  };
  const quiet = useRef(stop);
  quiet.current = stop;
  useEffect(() => () => quiet.current(), []);
  // A change is heard once the hand rests. (Saved, or put back as it was, it
  // is no change: that would begin again from the first stroke.)
  useEffect(() => {
    if (!plays.current || check(draft) || (told.current && sameShape(draft, told.current.pattern))) return;
    const id = window.setTimeout(() => plays.current && play(plays.current.deck, draft), 150);
    return () => window.clearTimeout(id);
  }, [draft.strokes, draft.closed]);
  useAnimationFrame(() => {
    const p = plays.current;
    const run = p ? deckNow(p.deck)?.scratch : null;
    const mine = run?.id === TRY_RUN ? run : null;
    if (head.current) {
      head.current.style.display = mine?.beat != null ? "" : "none";
      if (mine?.beat != null) head.current.style.left = `calc(${SIDE}px + (100% - ${2 * SIDE}px) * ${Math.min(mine.beat, total) / total})`;
    }
    if (p && !stillListening(p, run?.id ?? null, live.receivedAt)) {
      plays.current = null;
      setListening(false);
    }
  });

  // --------------------------------------------------- opening, saving --
  const asking = useRef(false);
  const [saving, setSaving] = useState(false);
  /** Counts the patterns opened. */
  const opened = useRef(0);
  const leave = async (question: string, then: () => void) => {
    if (dirty) {
      if (asking.current) return;
      asking.current = true;
      const sure = await ask(question, { title: TITLE, kind: "warning" }).finally(() => (asking.current = false));
      if (!sure) return;
    }
    then();
  };
  const close = () => leave("Закрыть без сохранения?", () => useScratch.setState({ edit: null }));
  const open = (p: ScratchPattern) => {
    opened.current++;
    setDraft(p);
    setBase(p);
    setStroke(0);
    setError(null);
  };
  const copy = () => {
    const was = base;
    open({ ...draft, id: "", builtIn: false, name: freeName(draft.name, view.patterns.map((p) => p.name)) });
    // Changes that were not saved are only in the copy now: closing asks.
    if (dirty) setBase(was);
  };
  useEscape(true, box, () => void close());

  const save = async (pad: number | null) => {
    // (A new one sent twice would be kept twice.)
    if (saving) return;
    const bad = check(draft);
    if (bad) return setError(bad);
    const at = opened.current;
    setSaving(true);
    try {
      const r = await api.scratchSave(bare(draft), pad);
      useScratch.setState({ view: r.view });
      // Another one has been opened meanwhile: that is not the one saved.
      if (opened.current !== at) return;
      const kept = r.view.patterns.find((p) => p.id === r.id) ?? { ...draft, id: r.id };
      setBase(kept);
      // Changed further while it was being saved: those changes stay.
      setDraft((d) => (d === draft ? kept : { ...d, id: r.id }));
      setError(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };
  /** Opened from a pad, a new pattern goes on that pad. */
  const target = draft.id ? null : start.pad;
  const toPad = (pad: number) => {
    if (!draft.id || dirty) return void save(pad);
    setScratch({ pads: view.pads.map((id, i) => (i === pad ? draft.id : id)) });
  };
  const first = () => open(view.patterns.find((p) => p.id === view.pads[start.pad ?? 0]) ?? view.patterns[0] ?? fresh());
  const remove = async () => {
    if (!draft.id) return leave("Удалить несохранённый скретч?", first);
    if (!(await ask(`Удалить скретч «${base.name}»?`, { title: TITLE, kind: "warning" }))) return;
    try {
      const next = await api.scratchDelete(draft.id);
      useScratch.setState({ view: next });
      open(next.patterns.find((p) => p.id === next.pads[start.pad ?? 0]) ?? next.patterns[0]);
    } catch (e) {
      setError(String(e));
    }
  };

  const change = (p: ScratchPattern) => {
    setDraft(p);
    setError(null);
  };
  const list = draft.id ? view.patterns : [...view.patterns, draft];

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && void close()}>
      <div className="modal wide scratch-editor" ref={box} tabIndex={-1} role="dialog" aria-label={TITLE} style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}>
        <header>
          <h2>{TITLE}</h2>
          <button className="icon-btn" onClick={() => void close()} title="Закрыть" aria-label="Закрыть">
            ×
          </button>
        </header>
        <div className="scr-cols">
          <aside className="scr-list">
            <div className="scr-names">
              {list.map((p) => {
                const shown = p.id === draft.id ? draft : p;
                const on = view.pads.flatMap((id, i) => (p.id && id === p.id ? [i + 1] : []));
                return (
                  <button
                    key={p.id || "new"}
                    className={`scr-name ${p.id === draft.id ? "on" : ""}`}
                    onClick={() => p.id !== draft.id && void leave("Перейти без сохранения?", () => open(p))}
                    title={on.length ? `${p.name}: пэд ${on.join(", ")}` : p.name}
                  >
                    <Mini p={shown} />
                    <span>{shown.name || "—"}</span>
                    <i>{on.join(" ")}</i>
                  </button>
                );
              })}
            </div>
            <div className="scr-row">
              <button className="small" onClick={() => void leave("Перейти без сохранения?", () => open(fresh()))}>
                Новый
              </button>
              <button className="small" onClick={() => copy()}>
                Копия
              </button>
              <button className="small danger" disabled={locked} onClick={() => void remove()}>
                Удалить
              </button>
            </div>
          </aside>

          <div className="scr-main">
            <div className="scr-row">
              <span className="scr-label">Название</span>
              <input
                className="text-input scr-title"
                value={draft.name}
                maxLength={NAME_MAX}
                disabled={locked}
                aria-label="Название"
                onChange={(e) => change({ ...draft, name: e.target.value })}
                onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
              />
              <span className="scr-label">Длина</span>
              <div className="cl-seg compact" style={{ "--c": "var(--deck)" } as React.CSSProperties}>
                {LENGTHS.map((n) => (
                  <button key={n} className={Math.abs(total - n) < 1e-6 ? "on" : ""} disabled={locked} onClick={() => change(setLength(draft, n))} aria-label={`Длина в долях: ${n}`}>
                    {n === 0.5 ? "½" : n}
                  </button>
                ))}
              </div>
            </div>

            <div className="scr-draw">
              <Graph p={draft} locked={locked} stroke={k} onStroke={setStroke} onChange={change} />
              <Lane p={draft} locked={locked} onChange={change} />
              <div className="scr-head" ref={head} style={{ display: "none" }} />
            </div>

            <div className="scr-row">
              <span className="scr-label">
                Движение
                <button className="tiny" disabled={k <= 0} onClick={() => setStroke(k - 1)} aria-label="Предыдущее движение">
                  ‹
                </button>
                <b>
                  {k + 1}/{draft.strokes.length}
                </b>
                <button className="tiny" disabled={k >= draft.strokes.length - 1} onClick={() => setStroke(k + 1)} aria-label="Следующее движение">
                  ›
                </button>
              </span>
              <div className="cl-seg compact" style={{ "--c": "var(--deck)" } as React.CSSProperties}>
                {CURVES.map((c) => (
                  <button key={c.id} className={draft.strokes[k]?.curve === c.id ? "on" : ""} disabled={locked} onClick={() => change(setCurve(draft, k, c.id))}>
                    {c.label}
                  </button>
                ))}
              </div>
              <button className={`small ${strokeMuted(draft, k) ? "on" : ""}`} disabled={locked} aria-pressed={strokeMuted(draft, k)} onClick={() => change(muteStroke(draft, k))} title="Закрыть фейдер на всё это движение">
                Без звука
              </button>
            </div>
            <p className="scr-note">
              {locked
                ? "Встроенный скретч не меняется — сохраните копию"
                : "Клик — точка, тянуть — двигать, двойной клик — убрать. Правый клик по линии — характер движения. На полосе «Фейдер» тянуть — закрыть звук"}
            </p>

            <div className="scr-row">
              <div className="cl-seg compact">
                {shownDecks(four).map((d) => (
                  <button
                    key={d}
                    className={d === deck ? "on" : ""}
                    style={{ "--c": DECK_COLORS[d] } as React.CSSProperties}
                    onClick={() => {
                      if (d === deck) return;
                      const on = plays.current != null;
                      stop();
                      setDeck(d);
                      if (on) play(d, draft);
                    }}
                    title={`Слушать на деке ${DECK_NAMES[d]}`}
                  >
                    {DECK_NAMES[d]}
                  </button>
                ))}
              </div>
              <button className={`small ${pfl ? "on" : ""}`} aria-pressed={pfl} onClick={() => api.deck(deck, { type: "setPfl", value: !pfl })} title="Прослушка в наушниках" aria-label="Прослушка в наушниках">
                🎧
              </button>
              <button
                className={`small scr-listen ${listening ? "on" : ""}`}
                disabled={!loaded && !listening}
                onClick={() => {
                  if (listening) {
                    stop();
                    setListening(false);
                    return;
                  }
                  const bad = check(draft);
                  if (bad) return setError(bad);
                  setError(null);
                  play(deck, draft);
                }}
              >
                {listening ? "■ Стоп" : "▶ Слушать"}
              </button>
              <span className="scr-note">
                {!loaded ? "Загрузите трек на деку, чтобы слушать" : audible ? "Дека слышна в зале. Чтобы слушать только в наушниках, опустите её фейдер и включите 🎧" : ""}
              </span>
            </div>
          </div>
        </div>

        {error && <p className="error">{error}</p>}
        <footer>
          <span className="scr-label">На пэд</span>
          {view.pads.map((id, i) => (
            <button
              key={i}
              className={`tiny scr-to ${draft.id && id === draft.id ? "on" : ""} ${target === i ? "scr-target" : ""}`}
              disabled={saving}
              onClick={() => toPad(i)}
              title={target === i ? `Сохранится на пэд ${i + 1}` : `Сейчас: ${view.patterns.find((p) => p.id === id)?.name ?? "—"}`}
            >
              {i + 1}
            </button>
          ))}
          <span className="scr-gap" />
          <button className="small primary" disabled={saving || locked || (!!draft.id && !dirty)} onClick={() => void save(target)}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}

/** The pattern in the list. */
function Mini({ p }: { p: ScratchPattern }) {
  const [w, h] = [36, 16];
  const far = Math.max(0.25, reachOf(p));
  return (
    <svg className="scr-mini" width={w} height={h} aria-hidden="true">
      <path d={svgPath(p, w / Math.max(length(p), 1e-6), (h / 2 - 1.5) / far)} transform={`translate(0 ${h / 2})`} />
    </svg>
  );
}

/** Width there is to draw on, followed. */
function useWidth<T extends Element>() {
  const ref = useRef<T>(null);
  const [w, setW] = useState(600);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setW(Math.max(50, el.clientWidth - 2 * SIDE)));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, w] as const;
}

/** Lines at the beats, thin ones at the quarters while there is room. */
function BeatLines({ total, sx, h }: { total: number; sx: number; h: number }) {
  const per = sx / 4 >= 16 ? 4 : 1;
  return (
    <>
      {Array.from({ length: Math.max(0, Math.ceil(total * per - 1e-6) - 1) }, (_, i) => (
        <line key={i} className={(i + 1) % per ? "scr-line" : "scr-line beat"} x1={((i + 1) / per) * sx} x2={((i + 1) / per) * sx} y1={0} y2={h} />
      ))}
    </>
  );
}

function Graph({ p, locked, stroke, onStroke, onChange }: { p: ScratchPattern; locked: boolean; stroke: number; onStroke(k: number): void; onChange(p: ScratchPattern): void }) {
  const [ref, w] = useWidth<SVGSVGElement>();
  /** Where the points were when the hand came down: each move is worked out
   * from there, so one that ran into a limit comes back out of it. */
  const drag = useRef<{ from: ScratchPattern; undo: ScratchPattern; i: number; db: number; dt: number } | null>(null);
  // Some room past the farthest point, to pull it there; the scale waits
  // until the hand is off, or it would run away from it.
  const [held, setHeld] = useState<number | null>(null);
  const range = held ?? Math.max(1, reachOf(p)) + 0.25;
  const total = length(p);
  const sx = w / total;
  const sy = (GRAPH / 2 - EDGE) / range;
  const mid = GRAPH / 2;
  const list = nodes(p);
  const [a, b] = spanOf(p, stroke);

  const at = (e: { clientX: number; clientY: number }) => {
    const r = ref.current!.getBoundingClientRect();
    const [x, y] = [e.clientX - r.left - SIDE, e.clientY - r.top];
    let near = -1;
    let best = NEAR;
    list.forEach((n, i) => {
      const d = Math.hypot(n.beat * sx - x, mid - n.travel * sy - y);
      if (i > 0 && d < best) [near, best] = [i, d];
    });
    return { beat: x / sx, travel: Math.max(-range, Math.min(range, (mid - y) / sy)), near };
  };
  const end = () => {
    drag.current = null;
    setHeld(null);
  };

  return (
    <svg
      ref={ref}
      className={`scr-graph ${locked ? "locked" : ""}`}
      height={GRAPH}
      role="img"
      aria-label="Положение пластинки по долям"
      onPointerDown={(e) => {
        // (Ctrl and a click is the right click of a Mac.)
        if (locked || e.button !== 0 || e.ctrlKey) return;
        e.preventDefault();
        const { beat, travel, near } = at(e);
        let from = p;
        let i = near;
        if (near < 0) {
          const put = { index: 0 };
          from = addNode(p, beat, travel, e.shiftKey, put);
          if (from === p) return;
          i = put.index;
          onChange(from);
        }
        const n = nodes(from)[i];
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { from, undo: p, i, db: near < 0 ? 0 : n.beat - beat, dt: near < 0 ? 0 : n.travel - travel };
        setHeld(range);
        onStroke(i - 1);
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        const { beat, travel } = at(e);
        onChange(moveNode(d.from, d.i, beat + d.db, travel + d.dt, e.shiftKey));
      }}
      onPointerUp={end}
      onPointerCancel={() => {
        if (drag.current) onChange(drag.current.undo);
        end();
      }}
      onDoubleClick={(e) => {
        const { near } = at(e);
        if (locked || near < 0) return;
        onChange(removeNode(p, near));
        onStroke(Math.max(0, near - 1));
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        if (locked) return;
        const i = strokeAt(p, at(e).beat);
        onStroke(i);
        onChange(cycleCurve(p, i));
      }}
    >
      <defs>
        <clipPath id="scr-heard">
          {openSpans(p).map(([x, y]) => (
            <rect key={x} x={x * sx} y={0} width={(y - x) * sx} height={GRAPH} />
          ))}
        </clipPath>
      </defs>
      <g transform={`translate(${SIDE} 0)`}>
        {!locked && <rect className="scr-chosen" x={a * sx} y={0} width={(b - a) * sx} height={GRAPH} />}
        <BeatLines total={total} sx={sx} h={GRAPH} />
        {Array.from({ length: 2 * Math.floor(range) + 1 }, (_, i) => i - Math.floor(range)).map((n) => (
          <line key={n} className={n === 0 ? "scr-line zero" : "scr-line beat"} x1={0} x2={w} y1={mid - n * sy} y2={mid - n * sy} />
        ))}
        <text className="scr-axis" x={6} y={14}>
          ↑ вперёд
        </text>
        <text className="scr-axis" x={6} y={GRAPH - 6}>
          ↓ назад
        </text>
        <path className="scr-path cut" d={svgPath(p, sx, sy)} transform={`translate(0 ${mid})`} />
        <g clipPath="url(#scr-heard)">
          <path className="scr-path" d={svgPath(p, sx, sy)} transform={`translate(0 ${mid})`} />
        </g>
        {list.map((n, i) => (
          <circle key={i} className={`scr-dot ${i === 0 ? "start" : ""} ${!locked && (i === stroke + 1 || i === stroke) ? "on" : ""}`} cx={n.beat * sx} cy={mid - n.travel * sy} r={i === 0 || locked ? 3.5 : 5} />
        ))}
      </g>
    </svg>
  );
}

/** The fader: lit where it is open. A drag shuts it, or opens it when it
 * starts on a shut part. */
function Lane({ p, locked, onChange }: { p: ScratchPattern; locked: boolean; onChange(p: ScratchPattern): void }) {
  const [ref, w] = useWidth<SVGSVGElement>();
  const drag = useRef<{ from: ScratchPattern; beat: number; shut: boolean } | null>(null);
  const total = length(p);
  const sx = w / total;
  const beatOf = (e: React.PointerEvent) => Math.max(0, Math.min(total, (e.clientX - ref.current!.getBoundingClientRect().left - SIDE) / sx));
  const drawn = (d: { from: ScratchPattern; beat: number; shut: boolean }, beat: number, fine: boolean) => onChange(setClosed(d.from, ...cells(d.beat, beat, fine), d.shut));
  return (
    <div className="scr-lane">
      <span className="scr-cap">Фейдер</span>
      <svg
        ref={ref}
        className={locked ? "locked" : ""}
        height={LANE}
        role="img"
        aria-label="Фейдер по долям"
        onPointerDown={(e) => {
          if (locked || e.button !== 0 || e.ctrlKey) return;
          e.preventDefault();
          e.currentTarget.setPointerCapture(e.pointerId);
          const beat = beatOf(e);
          drag.current = { from: p, beat, shut: !closedAt(p, beat) };
          drawn(drag.current, beat, e.shiftKey);
        }}
        onPointerMove={(e) => drag.current && drawn(drag.current, beatOf(e), e.shiftKey)}
        onPointerUp={() => (drag.current = null)}
        onPointerCancel={() => {
          if (drag.current) onChange(drag.current.from);
          drag.current = null;
        }}
      >
        <g transform={`translate(${SIDE} 0)`}>
          {openSpans(p).map(([a, b]) => (
            <rect key={a} className="scr-open" x={a * sx} y={0} width={(b - a) * sx} height={LANE} />
          ))}
          <BeatLines total={total} sx={sx} h={LANE} />
        </g>
      </svg>
    </div>
  );
}
