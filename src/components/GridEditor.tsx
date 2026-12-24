// Beat grid editor: tempo, TAP, sliding the grid and the bar, anchors for a
// floating grid, metronome, undo. Takes the place of the pads while open.
import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../lib/api";
import {
  addAnchor,
  BPM_MAX,
  BPM_MIN,
  clearAnchors,
  downbeatAt,
  isFloating,
  MAX_ANCHORS,
  normalize,
  removeAnchor,
  scaleBpm,
  shiftDownbeat,
  shiftGrid,
  Tapper,
  tempoRange,
  validBpm,
  validGrid,
  withBpm,
  type Grid,
} from "../lib/grid";
import { live, trackPosition, useStore } from "../lib/store";

/** Grid nudge, in seconds; with Shift, the fine step. */
const NUDGE = 0.005;
const NUDGE_FINE = 0.001;

/** What a grid edit replaced: the grid, and whether it was set by hand. */
interface Before {
  grid: Grid | null;
  edited: boolean;
}

/** Undo history per loaded track (by track id), kept while the app runs. */
const history = new Map<number, Before[]>();

export function GridEditor({ deck }: { deck: number }) {
  const d = useStore(
    useShallow((s) => {
      const x = s.decks[deck];
      return {
        trackId: x.trackId,
        bpm: x.bpm,
        firstBeat: x.firstBeat,
        anchors: x.anchors,
        edited: x.gridEdited,
        ready: !!x.meta && !x.loading && !x.analyzing && x.trackId !== 0,
      };
    }),
  );
  const metronome = useStore((s) => s.status?.decks[deck]?.metronome ?? false);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const notify = useStore((s) => s.notify);
  const [text, setText] = useState("");
  const [tapBpm, setTapBpm] = useState<number | null>(null);
  const [taps, setTaps] = useState(0);
  const [, rerender] = useState(0);
  const tapper = useRef(new Tapper());
  /** This run of taps already has its undo step. */
  const tapUndone = useRef(false);

  useEffect(() => setText(d.bpm ? d.bpm.toFixed(2) : ""), [d.bpm]);
  useEffect(() => {
    tapper.current.reset();
    setTaps(0);
    setTapBpm(null);
  }, [d.trackId]);
  // Never leave the click running into the mix once the editor closes.
  useEffect(
    () => () => {
      if (live.status?.decks[deck]?.metronome) api.deck(deck, { type: "setMetronome", value: false });
    },
    [deck],
  );

  const grid: Grid | null = d.bpm ? (d.anchors.length >= 2 ? { bpm: d.bpm, firstBeat: d.firstBeat, anchors: d.anchors } : { bpm: d.bpm, firstBeat: d.firstBeat }) : null;
  const floating = !!grid && isFloating(grid);
  const undo = history.get(d.trackId) ?? [];
  const pos = () => trackPosition(deck);

  const clearTaps = () => {
    tapper.current.reset();
    setTaps(0);
    setTapBpm(null);
  };
  const remember = () => {
    history.set(d.trackId, [...undo.slice(-49), { grid, edited: d.edited }]);
    rerender((n) => n + 1);
  };
  const apply = (g: Grid, withUndo = true) => {
    if (!validGrid(g)) {
      notify(isFloating(g) ? `Темп между якорями должен быть от ${BPM_MIN} до ${BPM_MAX} BPM` : `BPM должен быть от ${BPM_MIN} до ${BPM_MAX}`);
      return;
    }
    if (withUndo) remember();
    api.setGrid(deck, d.trackId, g.bpm, g.firstBeat, g.anchors).catch((e) => notify(String(e)));
  };
  const edit = (f: (g: Grid) => Grid | string | null) => {
    if (!grid) return;
    const g = f(grid);
    if (typeof g === "string") notify(g);
    else if (g) apply(g);
  };

  const commitText = () => {
    const v = Number(text.replace(",", "."));
    if (!validBpm(v)) {
      if (text.trim() !== "") notify(`BPM должен быть от ${BPM_MIN} до ${BPM_MAX}`);
      setText(d.bpm ? d.bpm.toFixed(2) : "");
      return;
    }
    if (grid && Math.abs(v - grid.bpm) < 0.001) return;
    apply(grid ? withBpm(grid, v, pos()) : normalize({ bpm: v, firstBeat: pos() }));
  };

  const tap = () => {
    if (!d.ready) return;
    const playing = !!live.status?.decks[deck]?.playing;
    // While playing, taps are timed on the track itself, so the pitch fader
    // and key lock do not matter.
    const t = playing ? pos() : performance.now() / 1000;
    const r = tapper.current.tap(t, playing ? "track" : "wall");
    setTaps(tapper.current.count);
    if (tapper.current.count === 1) tapUndone.current = false;
    if (!r) {
      setTapBpm(null);
      return;
    }
    setTapBpm(r.bpm);
    const bpm = Math.round(r.bpm * 100) / 100;
    const anchor = playing ? r.first : pos();
    apply(grid ? withBpm(grid, bpm, anchor) : normalize({ bpm, firstBeat: anchor }), !tapUndone.current);
    tapUndone.current = true;
  };

  const undoLast = () => {
    const last = undo[undo.length - 1];
    if (!last) return;
    history.set(d.trackId, undo.slice(0, -1));
    rerender((n) => n + 1);
    clearTaps();
    if (last.edited && last.grid) apply(last.grid, false);
    else api.resetGrid(deck, d.trackId).catch((e) => notify(String(e)));
  };

  const reset = () => {
    remember();
    clearTaps();
    api.resetGrid(deck, d.trackId).catch((e) => notify(String(e)));
  };

  const nudge = (e: React.MouseEvent, dir: number) => edit((g) => shiftGrid(g, dir * (e.shiftKey ? NUDGE_FINE : NUDGE)));
  const off = !d.ready;
  const noGrid = off || !grid;
  const [slowest, fastest] = grid ? tempoRange(grid) : [0, 0];
  const anchors = floating ? d.anchors.length : 0;

  return (
    <div className="grid-editor">
      <div className="grid-head">
        <span className="grid-title">СЕТКА</span>
        <span className={`grid-source ${d.edited ? "edited" : ""}`} title={d.edited ? "Сетка поправлена вручную и запомнена для трека" : "Сетка из анализа"}>
          {d.edited ? "ВРУЧНУЮ" : grid ? "АНАЛИЗ" : "НЕТ"}
        </span>
        <button className="grid-head-btn" disabled={off || undo.length === 0} onClick={undoLast} title="Отменить последнюю правку сетки" aria-label="Отменить последнюю правку сетки">
          ↶
        </button>
        <button className="grid-head-btn" disabled={off || !d.edited} onClick={reset} title="Вернуть сетку из анализа">
          СБРОС
        </button>
        <button className="pad-nav" onClick={() => setDeckUi(deck, { gridEdit: false })} title="Закрыть редактор сетки" aria-label="Закрыть редактор сетки">
          ✕
        </button>
      </div>
      <div className="grid-row">
        <input
          className={`grid-bpm ${floating ? "floating" : ""}`}
          value={floating ? `${slowest.toFixed(1)}–${fastest.toFixed(1)}` : text}
          disabled={off || floating}
          inputMode="decimal"
          aria-label="BPM трека"
          title={
            floating
              ? `Плавающая сетка: темп от ${slowest.toFixed(2)} до ${fastest.toFixed(2)} BPM, его задают якоря. До первого и после последнего якоря — ${grid?.bpm.toFixed(2)}`
              : `BPM трека без учёта питча (${BPM_MIN}–${BPM_MAX}). Enter — применить; доля у плейхеда остаётся на месте`
          }
          onChange={(e) => setText(e.target.value)}
          onBlur={commitText}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
            if (e.key === "Escape") {
              setText(d.bpm ? d.bpm.toFixed(2) : "");
              e.currentTarget.blur();
            }
          }}
        />
        <button className="small" disabled={noGrid} onClick={() => edit((g) => scaleBpm(g, 0.5))} title="Половина темпа (такты остаются на месте)">
          /2
        </button>
        <button className="small" disabled={noGrid} onClick={() => edit((g) => scaleBpm(g, 2))} title="Двойной темп (такты остаются на месте)">
          ×2
        </button>
      </div>
      <div className="grid-row">
        <button
          className="small grid-tap"
          disabled={off || floating}
          onPointerDown={(e) => {
            if (e.button === 0) tap();
          }}
          title={floating ? "На плавающей сетке темп задают якоря" : "Стучите в такт (от 4 ударов). Пока трек играет, сетка встаёт по ударам"}
        >
          {tapBpm ? tapBpm.toFixed(1) : taps ? `TAP ${taps}/${Tapper.MIN_TAPS}` : "TAP"}
        </button>
        <button
          className="small"
          disabled={noGrid || floating || (!!grid && Number.isInteger(grid.bpm))}
          onClick={() => edit((g) => withBpm(g, Math.round(g.bpm), pos()))}
          title="Округлить BPM до целого"
        >
          ≈
        </button>
      </div>
      <div className="grid-row labeled">
        <span className="grid-label" title="Сдвинуть всю сетку">
          СЕТКА
        </span>
        <button className="small" disabled={noGrid} onClick={(e) => nudge(e, -1)} title="Сетку раньше на 5 мс (Shift — 1 мс)" aria-label="Сетку раньше">
          ◀
        </button>
        <button className="small" disabled={noGrid} onClick={(e) => nudge(e, 1)} title="Сетку позже на 5 мс (Shift — 1 мс)" aria-label="Сетку позже">
          ▶
        </button>
        <button
          className={`small ${metronome ? "on" : ""}`}
          disabled={noGrid}
          onClick={() => api.deck(deck, { type: "setMetronome", value: !metronome })}
          title="Метроном: щелчок на каждую долю, выше — на первую долю такта. Выключается вместе с редактором"
        >
          КЛИК
        </button>
      </div>
      <div className="grid-row labeled">
        <span className="grid-label" title="Какая доля открывает такт">
          ТАКТ
        </span>
        <button className="small" disabled={noGrid} onClick={() => edit((g) => shiftDownbeat(g, -1))} title="Начало такта на долю раньше" aria-label="Такт на долю раньше">
          ◀
        </button>
        <button className="small" disabled={noGrid} onClick={() => edit((g) => shiftDownbeat(g, 1))} title="Начало такта на долю позже" aria-label="Такт на долю позже">
          ▶
        </button>
        <button
          className="small"
          disabled={noGrid}
          onClick={() => edit((g) => downbeatAt(g, pos()))}
          title={floating ? "Доля у плейхеда — первая в такте (доли остаются на местах)" : "Первая доля такта — здесь, у плейхеда"}
        >
          1 ЗДЕСЬ
        </button>
      </div>
      <div className="grid-row labeled">
        <span className="grid-label" title={`Якоря плавающей сетки (до ${MAX_ANCHORS}), для треков с живым темпом`}>
          {anchors ? `ЯК ${anchors}` : "ЯКОРЬ"}
        </span>
        <button
          className="small"
          disabled={noGrid}
          onClick={() => edit((g) => addAnchor(g, pos()))}
          title="Якорь: ближайшая доля встаёт точно на плейхед, между соседними якорями доли растягиваются или сжимаются. Поставьте плейхед на удар и нажмите"
          aria-label="Поставить якорь у плейхеда"
        >
          +
        </button>
        <button
          className="small"
          disabled={noGrid || !floating}
          onClick={() => edit((g) => removeAnchor(g, pos()))}
          title="Убрать ближайший к плейхеду якорь"
          aria-label="Убрать ближайший якорь"
        >
          −
        </button>
        <button
          className="small"
          disabled={noGrid || !floating}
          onClick={() => edit((g) => clearAnchors(g, pos()))}
          title="Убрать все якоря: снова ровная сетка, доля у плейхеда остаётся на месте"
        >
          ✕ ВСЕ
        </button>
      </div>
    </div>
  );
}
