import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { dropOnSamplerPad } from "../lib/sampler";
import { folderName, formatBpm, formatTime, keysCompatible, pitchSemitones, shiftedKey } from "../lib/format";
import { DECK_COLORS, DECK_NAMES, live, useStore, type SortKey } from "../lib/store";
import type { LibraryTrack } from "../lib/types";
import { ContextMenu, type MenuItem } from "./ContextMenu";

const IS_MAC = navigator.userAgent.includes("Mac");

const ROW = 28;

const COLUMNS: { key: SortKey; label: string; className: string }[] = [
  { key: "title", label: "Название", className: "c-title" },
  { key: "artist", label: "Артист", className: "c-artist" },
  { key: "bpm", label: "BPM", className: "c-bpm" },
  { key: "key", label: "Тон", className: "c-key" },
  { key: "duration", label: "Время", className: "c-time" },
  { key: "genre", label: "Жанр", className: "c-genre" },
];

function compare(a: LibraryTrack, b: LibraryTrack, key: SortKey): number {
  switch (key) {
    case "bpm":
      return (a.bpm ?? 0) - (b.bpm ?? 0);
    case "duration":
      return a.duration - b.duration;
    case "added":
      return a.added - b.added;
    case "key":
      return (a.camelot ?? a.key ?? "").localeCompare(b.camelot ?? b.key ?? "", undefined, { numeric: true });
    default:
      return (a[key] || "￿").localeCompare(b[key] || "￿", undefined, { sensitivity: "base" });
  }
}

/** Effective BPM and key of the deck the DJ is most likely mixing into. */
function useReference() {
  const decks = useStore((s) => s.decks);
  const ref = useStore((s) => {
    const ds = s.status?.decks ?? [];
    const playing = ds.findIndex((d) => d?.playing);
    return playing >= 0 ? playing : -1;
  });
  const tempo = useStore((s) => (ref >= 0 ? s.status?.decks[ref]?.tempo ?? 0 : 0));
  const semitones = useStore((s) => (ref >= 0 ? pitchSemitones(s.status?.decks[ref]) : 0));
  if (ref < 0) return null;
  const d = decks[ref];
  // Match against the key being heard, after key shift / tempo.
  const camelot = shiftedKey(d.camelot, semitones)?.camelot ?? d.camelot;
  return { bpm: d.bpm ? d.bpm * (1 + tempo) : null, camelot };
}

export function Browser() {
  const library = useStore((s) => s.library);
  const search = useStore((s) => s.search);
  const folder = useStore((s) => s.folder);
  const sort = useStore((s) => s.sort);
  const selected = useStore((s) => s.selected);
  const selection = useStore((s) => s.selection);
  const scanning = useStore((s) => s.scanning);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const picked = useMemo(() => new Set(selection), [selection]);
  const unanalyzed = useMemo(() => library.tracks.reduce((n, t) => n + (t.analyzed ? 0 : 1), 0), [library]);
  const reference = useReference();
  const list = useRef<HTMLDivElement>(null);
  const searchBox = useRef<HTMLInputElement>(null);
  const [scroll, setScroll] = useState(0);
  const [height, setHeight] = useState(300);

  const tracks = useMemo(() => {
    const words = search.toLowerCase().split(/\s+/).filter(Boolean);
    let out = library.tracks.filter((t) => folder == null || t.folder === folder);
    if (words.length) {
      out = out.filter((t) => {
        const hay = `${t.title} ${t.artist} ${t.album} ${t.genre} ${t.camelot ?? ""} ${t.key ?? ""}`.toLowerCase();
        return words.every((w) => hay.includes(w));
      });
    }
    out = [...out].sort((a, b) => compare(a, b, sort.key) * (sort.desc ? -1 : 1));
    return out;
  }, [library, search, folder, sort]);

  // Expose the visible list for keyboard navigation.
  useEffect(() => {
    visibleTracks = tracks;
  }, [tracks]);

  useEffect(() => {
    const el = list.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setHeight(el.clientHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Keep the selected row in view.
  useEffect(() => {
    const el = list.current;
    const i = tracks.findIndex((t) => t.path === selected);
    if (!el || i < 0) return;
    const top = i * ROW;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + ROW > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW - el.clientHeight;
  }, [selected, tracks]);

  useEffect(() => {
    const focus = () => searchBox.current?.focus();
    window.addEventListener("dj-focus-search", focus);
    return () => window.removeEventListener("dj-focus-search", focus);
  }, []);

  const first = Math.max(0, Math.floor(scroll / ROW) - 5);
  const last = Math.min(tracks.length, Math.ceil((scroll + height) / ROW) + 5);

  const addFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Добавить папку с музыкой" });
    if (typeof dir === "string") {
      api.addFolder(dir).catch((e) => useStore.getState().notify(String(e)));
    }
  };

  /** Click, Shift-click (a range) and Cmd/Ctrl-click (one more) select rows. */
  const pick = (e: React.PointerEvent, t: LibraryTrack) => {
    const s = useStore.getState();
    if (e.shiftKey && s.selected) {
      const a = tracks.findIndex((x) => x.path === s.selected);
      const b = tracks.findIndex((x) => x.path === t.path);
      if (a >= 0 && b >= 0) {
        const [lo, hi] = a < b ? [a, b] : [b, a];
        useStore.setState({ selection: tracks.slice(lo, hi + 1).map((x) => x.path) });
        return;
      }
    }
    if (e.metaKey || (e.ctrlKey && !IS_MAC)) {
      const has = s.selection.includes(t.path);
      useStore.setState({
        selected: t.path,
        selection: has ? s.selection.filter((p) => p !== t.path) : [...s.selection, t.path],
      });
      return;
    }
    // Keep a selection of several when pressing on one of them (to drag
    // them all, or for the menu); a plain click on it narrows it later.
    if (s.selection.includes(t.path) && s.selection.length > 1) useStore.setState({ selected: t.path });
    else useStore.setState({ selected: t.path, selection: [t.path] });
  };

  const openMenu = (e: React.MouseEvent, t: LibraryTrack) => {
    e.preventDefault();
    let paths = useStore.getState().selection;
    if (!paths.includes(t.path)) {
      paths = [t.path];
      useStore.setState({ selected: t.path, selection: paths });
    }
    setMenu({ x: e.clientX, y: e.clientY, items: trackMenu(paths) });
  };

  const startDrag = (e: React.PointerEvent, t: LibraryTrack) => {
    if (e.button !== 0) return;
    const plain = !e.shiftKey && !e.metaKey && !e.ctrlKey;
    const x0 = e.clientX;
    const y0 = e.clientY;
    let dragging = false;
    const move = (ev: PointerEvent) => {
      if (!dragging && Math.hypot(ev.clientX - x0, ev.clientY - y0) > 6) dragging = true;
      if (dragging) useStore.setState({ drag: { track: t, x: ev.clientX, y: ev.clientY } });
    };
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (dragging) {
        useStore.setState({ drag: null });
        const el = document.elementFromPoint(ev.clientX, ev.clientY);
        if (dropOnSamplerPad(el, t.path)) return;
        const target = el?.closest("[data-deck]");
        if (target) useStore.getState().loadTrack(Number(target.getAttribute("data-deck")), t.path);
      } else if (plain) {
        useStore.setState({ selected: t.path, selection: [t.path] });
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  return (
    <section className="browser">
      <aside className="folders">
        <button className={`folder ${folder == null ? "on" : ""}`} onClick={() => useStore.setState({ folder: null })}>
          <span className="folder-icon">♫</span> Вся музыка <span className="count">{library.tracks.length}</span>
        </button>
        {library.folders.map((f) => (
          <div key={f} className={`folder ${folder === f ? "on" : ""}`} title={f}>
            <button className="folder-main" onClick={() => useStore.setState({ folder: f })}>
              <span className="folder-icon">▸</span> {folderName(f)}
            </button>
            <button
              className="folder-remove"
              title="Убрать папку из библиотеки (файлы не удаляются)"
              onClick={async () => {
                const lib = await api.removeFolder(f);
                useStore.setState({ library: lib, folder: folder === f ? null : folder });
              }}
            >
              ×
            </button>
          </div>
        ))}
        <div className="folder-actions">
          <button className="small" onClick={addFolder}>
            + Папка
          </button>
          <button className="small" onClick={() => api.rescan()} title="Пересканировать все папки" disabled={!library.folders.length}>
            ⟳
          </button>
        </div>
        {scanning && <div className="scanning">Сканирую {folderName(scanning)}…</div>}
        <AnalyzeBar unanalyzed={unanalyzed} />
      </aside>

      <div className="tracks">
        <div className="tracks-bar">
          <input
            ref={searchBox}
            className="search"
            placeholder="Поиск: артист, название, жанр, тональность…"
            value={search}
            onChange={(e) => useStore.setState({ search: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                useStore.setState({ search: "" });
                (e.target as HTMLInputElement).blur();
              }
            }}
          />
          <span className="tracks-count">{tracks.length} треков</span>
        </div>
        <div className="tracks-head">
          {COLUMNS.map((c) => (
            <button
              key={c.key}
              className={`th ${c.className} ${sort.key === c.key ? "sorted" : ""}`}
              onClick={() => useStore.setState({ sort: { key: c.key, desc: sort.key === c.key ? !sort.desc : false } })}
            >
              {c.label}
              {sort.key === c.key ? (sort.desc ? " ▾" : " ▴") : ""}
            </button>
          ))}
          <span className="th c-load" />
        </div>
        <div ref={list} className="tracks-list" onScroll={(e) => setScroll(e.currentTarget.scrollTop)}>
          {tracks.length === 0 ? (
            <div className="empty">
              {library.tracks.length === 0 ? (
                <>
                  <p>Библиотека пуста.</p>
                  <button className="small" onClick={addFolder}>
                    + Добавить папку с музыкой
                  </button>
                  <p className="hint">или перетащите аудиофайл прямо на деку</p>
                </>
              ) : (
                <p>Ничего не найдено</p>
              )}
            </div>
          ) : (
            <div style={{ height: tracks.length * ROW, position: "relative" }}>
              {tracks.slice(first, last).map((t, k) => {
                const i = first + k;
                const bpmMatch = reference?.bpm && t.bpm && Math.abs(t.bpm / reference.bpm - 1) < 0.04;
                const keyMatch = reference?.camelot && keysCompatible(t.camelot, reference.camelot);
                return (
                  <div
                    key={t.path}
                    className={`tr ${picked.has(t.path) ? "selected" : ""} ${selected === t.path ? "cursor" : ""} ${i % 2 ? "odd" : ""} ${t.analyzed ? "" : "raw"}`}
                    style={{ top: i * ROW, height: ROW }}
                    onPointerDown={(e) => {
                      if (e.button === 0) pick(e, t);
                      startDrag(e, t);
                    }}
                    onContextMenu={(e) => openMenu(e, t)}
                    onDoubleClick={() => loadToFreeDeck(t.path)}
                    title={t.path}
                  >
                    <span className="td c-title">{t.title}</span>
                    <span className="td c-artist">{t.artist}</span>
                    <span className={`td c-bpm ${bpmMatch ? "match" : ""}`}>{t.bpm ? formatBpm(t.bpm) : ""}</span>
                    <span className={`td c-key ${keyMatch ? "match" : ""}`}>{t.camelot ?? t.key ?? ""}</span>
                    <span className="td c-time">{t.duration ? formatTime(t.duration) : ""}</span>
                    <span className="td c-genre">{t.genre}</span>
                    <span className="td c-load">
                      {[0, 1].map((d) => (
                        <button
                          key={d}
                          className="load-btn"
                          style={{ "--deck": DECK_COLORS[d] } as React.CSSProperties}
                          onPointerDown={(e) => e.stopPropagation()}
                          onClick={() => useStore.getState().loadTrack(d, t.path)}
                          title={`Загрузить на деку ${DECK_NAMES[d]}`}
                        >
                          {DECK_NAMES[d]}
                        </button>
                      ))}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
    </section>
  );
}

/** What can be done with the selected tracks. */
function trackMenu(paths: string[]): MenuItem[] {
  const one = paths.length === 1 ? paths[0] : null;
  const st = useStore.getState();
  const fail = (e: unknown) => st.notify(String(e));
  return [
    ...[0, 1].map((d) => ({
      label: `На деку ${DECK_NAMES[d]}`,
      disabled: !one,
      onClick: () => one && st.loadTrack(d, one),
    })),
    {
      label: "Анализировать",
      hint: paths.length > 1 ? String(paths.length) : undefined,
      separator: true,
      disabled: !!st.analyze?.running,
      onClick: () => api.analyze(paths).catch(fail),
    },
    {
      label: IS_MAC ? "Показать в Finder" : "Показать в Проводнике",
      disabled: !one,
      onClick: () => one && api.reveal(one).catch(fail),
    },
  ];
}

/** Batch analysis: start it for the tracks not analysed yet, or follow it. */
function AnalyzeBar({ unanalyzed }: { unanalyzed: number }) {
  const progress = useStore((s) => s.analyze);
  if (progress?.running) {
    const pct = progress.total ? (100 * progress.done) / progress.total : 0;
    return (
      <div className="analyze-bar running" title="Анализ темпа, сетки и тональности">
        <div className="analyze-fill" style={{ width: `${pct}%` }} />
        <span>
          Анализ {progress.done} / {progress.total}
        </span>
        <button className="analyze-stop" title="Остановить" onClick={() => api.analyzeStop()}>
          ×
        </button>
      </div>
    );
  }
  if (!unanalyzed) return null;
  return (
    <button
      className="analyze-bar"
      title="Найти BPM, сетку и тональность треков, которые ещё не анализировались (в фоне)"
      onClick={() => api.analyze().catch((e) => useStore.getState().notify(String(e)))}
    >
      Анализировать {unanalyzed}
    </button>
  );
}

/** Tracks currently shown in the browser, in order (for keyboard navigation). */
export let visibleTracks: LibraryTrack[] = [];

/** Load into deck A unless it is playing, then B. */
export function loadToFreeDeck(path: string) {
  const ds = live.status?.decks ?? [];
  const deck = !ds[0]?.playing ? 0 : !ds[1]?.playing ? 1 : -1;
  if (deck < 0) {
    useStore.getState().notify("Обе деки играют — поставьте одну на паузу");
    return;
  }
  useStore.getState().loadTrack(deck, path);
}

export function DragGhost() {
  const drag = useStore((s) => s.drag);
  if (!drag) return null;
  return (
    <div className="drag-ghost" style={{ left: drag.x + 12, top: drag.y + 8 }}>
      {drag.track.artist ? `${drag.track.artist} — ` : ""}
      {drag.track.title}
    </div>
  );
}
