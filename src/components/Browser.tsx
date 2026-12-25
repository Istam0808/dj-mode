import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { dropOnSamplerPad } from "../lib/sampler";
import { dropOnBankPad } from "../lib/scratchStore";
import { formatBpm, formatTime, keysCompatible, pitchSemitones, shiftedKey, tracksLabel } from "../lib/format";
import { rowHeight } from "../lib/look";
import { parseRule, smartLabel, smartTracks, applyRule, type Reference } from "../lib/filters";
import { DECK_COLORS, DECK_NAMES, live, notifyNeural, shownDecks, trackPosition, useStore, type QuickFilters, type SortKey, type Source, type SourceItem } from "../lib/store";
import type { AutomixMode, AutomixSettings, LibraryTrack, ListView } from "../lib/types";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { PoiEditor } from "./PoiEditor";
import { LyricsEditor } from "./LyricsEditor";
import { TrackCleaner } from "./TrackCleaner";
import { TagEditor } from "./TagEditor";
import { TransitionEditor } from "./TransitionEditor";
import { VideoEditor } from "./VideoEditor";
import { KaraokePanel } from "./KaraokePanel";
import { RequestsPanel } from "./RequestsPanel";
import { SuggestPanel } from "./SuggestPanel";
import { LibrarySidebar } from "./LibrarySidebar";
import { SearchLink } from "./LinkCard";
import { NextBar } from "./NextBar";
import { parseLink } from "../lib/links";
import { hasWords, searchWords, trackText } from "../lib/search";
import { fileTitle } from "../lib/linkText";
import { deckTrack, dropOnLink, linkTracks } from "../lib/trackLinks";
import { barsLabel } from "../lib/mixTiming";
import { useNeural } from "../lib/neural";
import { prepareMenu, prepareNote, vocalOn } from "../lib/neuralInfo";

const IS_MAC = navigator.userAgent.includes("Mac");

/** "Already played" means within the last 12 hours. */
const SESSION_SECS = 12 * 3600;

const COLUMNS: { key: SortKey; label: string; className: string }[] = [
  { key: "title", label: "Название", className: "c-title" },
  { key: "artist", label: "Артист", className: "c-artist" },
  { key: "bpm", label: "BPM", className: "c-bpm" },
  { key: "key", label: "Тон", className: "c-key" },
  { key: "duration", label: "Время", className: "c-time" },
  { key: "genre", label: "Жанр", className: "c-genre" },
];

/** A row of the browser: a track and, in a playlist / history, its place. */
interface Row {
  t: LibraryTrack;
  /** Position in the playlist / history, from 0. */
  pos: number;
  /** History: when it came in. */
  played?: number;
  /** Not in the library (moved, deleted, on a drive that is not there). */
  missing?: boolean;
}

function compare(a: Row, b: Row, key: SortKey): number {
  const x = a.t;
  const y = b.t;
  switch (key) {
    case "pos":
      return a.pos - b.pos;
    case "bpm":
      return (x.bpm ?? 0) - (y.bpm ?? 0);
    case "duration":
      return x.duration - y.duration;
    case "added":
      return x.added - y.added;
    case "key":
      return (x.camelot ?? x.key ?? "").localeCompare(y.camelot ?? y.key ?? "", undefined, { numeric: true });
    default:
      return (x[key] || "￿").localeCompare(y[key] || "￿", undefined, { sensitivity: "base" });
  }
}

/** A file the library does not know: show its name. */
function placeholder(path: string): LibraryTrack {
  const file = path.split(/[\\/]/).pop() ?? path;
  return {
    path,
    title: file.replace(/\.[^.]+$/, ""),
    artist: "",
    album: "",
    genre: "",
    year: null,
    duration: 0,
    bpm: null,
    key: null,
    camelot: null,
    folder: "",
    added: 0,
    analyzed: true,
    rating: 0,
    color: null,
    comment: "",
    plays: 0,
    lastPlayed: null,
  };
}

function clock(unix: number): string {
  const d = new Date(unix * 1000);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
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

/** The rows a source shows, before search and sorting. */
function sourceRows(library: LibraryTrack[], items: SourceItem[] | null, source: Source, lists: ListView[], ref: Reference | null): Row[] {
  const now = Date.now() / 1000;
  if (source.kind === "smart") return smartTracks(source.id, library, { now, ref }).map((t, pos) => ({ t, pos }));
  if (source.kind === "filter") {
    const rule = parseRule(lists.find((l) => l.id === source.id)?.rule);
    return rule ? applyRule(library, rule, now).map((t, pos) => ({ t, pos })) : [];
  }
  if (!items) {
    const folder = source.kind === "folder" ? source.path : null;
    const out: Row[] = [];
    library.forEach((t, i) => {
      if (folder == null || t.folder === folder) out.push({ t, pos: i });
    });
    return out;
  }
  const byPath = new Map(library.map((t) => [t.path, t]));
  return items.map((it, pos) => {
    const t = byPath.get(it.path);
    return { t: t ?? placeholder(it.path), pos, played: it.played, missing: !t };
  });
}

export function Browser() {
  const editing = useStore((s) => s.editing);
  const library = useStore((s) => s.library);
  const search = useStore((s) => s.search);
  const source = useStore((s) => s.source);
  const items = useStore((s) => s.sourceItems);
  const lists = useStore((s) => s.lists);
  const sort = useStore((s) => s.sort);
  const selected = useStore((s) => s.selected);
  const selection = useStore((s) => s.selection);
  const fourDecks = useStore((s) => s.fourDecks);
  /** Height of a row, as `--lib-row` in the styles. */
  const row = rowHeight(useStore((s) => s.look.libraryFont));
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const picked = useMemo(() => new Set(selection), [selection]);
  const reference = useReference();
  const list = useRef<HTMLDivElement>(null);
  const searchBox = useRef<HTMLInputElement>(null);
  const [scroll, setScroll] = useState(0);
  const [height, setHeight] = useState(300);
  const [dropBefore, setDropBefore] = useState<string | null>(null);
  const quick = useStore((s) => s.quick);
  const decks = useStore((s) => s.decks);
  const listId = source.kind === "list" ? source.id : null;
  const isAutomix = listId != null && lists.find((l) => l.id === listId)?.kind === "automix";
  const ordered = source.kind !== "all" && source.kind !== "folder";
  const sessionStart = Date.now() / 1000 - SESSION_SECS;
  // What "compatible" is measured against: the playing deck, else a loaded one.
  const loaded = decks.find((d) => d.bpm);
  const refBpm = reference ? reference.bpm : (loaded?.bpm ?? null);
  const refKey = reference ? reference.camelot : (loaded?.camelot ?? null);

  const rows = useMemo(() => {
    const ref = refBpm || refKey ? { bpm: refBpm, camelot: refKey } : null;
    const words = searchWords(search);
    let out = sourceRows(library.tracks, items, source, lists, ref);
    if (words.length) out = out.filter(({ t }) => hasWords(trackText(t), words));
    out = quickFilter(out, quick, ref);
    return [...out].sort((a, b) => compare(a, b, sort.key) * (sort.desc ? -1 : 1));
  }, [library, items, source, lists, search, sort, quick, refBpm, refKey]);
  const tracks = useMemo(() => rows.map((r) => r.t), [rows]);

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
    const top = i * row;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + row > el.scrollTop + el.clientHeight) el.scrollTop = top + row - el.clientHeight;
  }, [selected, tracks, row]);

  useEffect(() => {
    const focus = () => searchBox.current?.focus();
    window.addEventListener("dj-focus-search", focus);
    return () => window.removeEventListener("dj-focus-search", focus);
  }, []);

  const first = Math.max(0, Math.floor(scroll / row) - 5);
  const last = Math.min(rows.length, Math.ceil((scroll + height) / row) + 5);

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
    // In the order shown.
    const set = new Set(paths);
    const inOrder = tracks.filter((x) => set.has(x.path)).map((x) => x.path);
    // In the Automix queue: the track this one is mixed from.
    let from: string | null = null;
    if (isAutomix && items && inOrder.length === 1) {
      const i = items.findIndex((x) => x.path === t.path);
      from = i > 0 ? items[i - 1].path : playingPath();
    }
    setMenu({ x: e.clientX, y: e.clientY, items: trackMenu(inOrder, listId, isAutomix ? from : undefined) });
  };

  const startDrag = (e: React.PointerEvent, t: LibraryTrack) => {
    if (e.button !== 0) return;
    const plain = !e.shiftKey && !e.metaKey && !e.ctrlKey;
    const x0 = e.clientX;
    const y0 = e.clientY;
    let dragging = false;
    let paths: string[] = [t.path];
    // Reordering a playlist: only in its own order, without a search.
    const canMove = listId != null && sort.key === "pos" && !sort.desc && !search.trim();
    const rowUnder = (x: number, y: number) => document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-row]");
    const move = (ev: PointerEvent) => {
      if (!dragging && Math.hypot(ev.clientX - x0, ev.clientY - y0) > 6) {
        dragging = true;
        const sel = new Set(useStore.getState().selection);
        paths = sel.has(t.path) ? tracks.filter((x) => sel.has(x.path)).map((x) => x.path) : [t.path];
      }
      if (dragging) {
        useStore.setState({ drag: { track: t, paths, x: ev.clientX, y: ev.clientY } });
        if (canMove) setDropBefore(rowUnder(ev.clientX, ev.clientY)?.dataset.row ?? null);
      }
    };
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setDropBefore(null);
      if (dragging) {
        // Before the drag ends: some places are there only while it lasts.
        const el = document.elementFromPoint(ev.clientX, ev.clientY);
        useStore.setState({ drag: null });
        const st = useStore.getState();
        if (dropOnSamplerPad(el, t.path)) return;
        if (dropOnBankPad(el, t.path)) return;
        if (dropOnLink(el, paths)) return;
        const deck = el?.closest("[data-deck]");
        if (deck) {
          st.loadTrack(Number(deck.getAttribute("data-deck")), t.path);
          return;
        }
        const target = el?.closest<HTMLElement>("[data-list]");
        if (target) {
          addToList(Number(target.dataset.list), paths);
          return;
        }
        if (el?.closest("[data-karaoke]")) {
          karaokeAdd(paths);
          return;
        }
        if (canMove && listId != null && el?.closest(".tracks-list")) {
          const before = rowUnder(ev.clientX, ev.clientY)?.dataset.row ?? null;
          if (before == null || !paths.includes(before)) api.listMove(listId, paths, before).catch((e) => st.notify(String(e)));
        }
      } else if (plain) {
        useStore.setState({ selected: t.path, selection: [t.path] });
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const title =
    source.kind === "list" || source.kind === "filter"
      ? lists.find((l) => l.id === source.id)?.name
      : source.kind === "history"
        ? "История"
        : source.kind === "smart"
          ? smartLabel(source.id)
          : null;

  const searchLink = parseLink(search) != null;

  return (
    <section className="browser">
      <LibrarySidebar />

      {source.kind === "karaoke" ? (
        <KaraokePanel />
      ) : source.kind === "requests" ? (
        <RequestsPanel />
      ) : source.kind === "suggest" ? (
        <SuggestPanel deck={source.deck} />
      ) : (
        <div className={`tracks ${ordered ? "numbered" : ""}`}>
          <div className="tracks-bar">
            {title && <span className="tracks-title">{title}</span>}
            <input
              ref={searchBox}
              className="search"
              placeholder="Поиск: артист, название, жанр, тональность… или ссылка на трек"
              value={search}
              onChange={(e) => useStore.setState({ search: e.target.value })}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  useStore.setState({ search: "" });
                  (e.target as HTMLInputElement).blur();
                }
              }}
            />
            <QuickChips hasRef={!!(refBpm || refKey)} />
            <span className="tracks-count">{tracksLabel(rows.length)}</span>
          </div>
          {isAutomix && <AutomixBar queued={rows.length} />}
          {!isAutomix && <NextBar />}
          {searchLink && <SearchLink text={search} onStart={() => useStore.setState({ search: "" })} />}
          <div className="tracks-head">
            {ordered && (
              <button
                className={`th c-pos ${sort.key === "pos" ? "sorted" : ""}`}
                title={source.kind === "history" ? "Когда прозвучал" : source.kind === "list" ? "Порядок в плейлисте" : "Порядок фильтра"}
                onClick={() => useStore.setState({ sort: { key: "pos", desc: sort.key === "pos" ? !sort.desc : false } })}
              >
                {source.kind === "history" ? "Когда" : "#"}
              </button>
            )}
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
            {rows.length === 0 ? (
              <div className="empty">
                {library.tracks.length === 0 && source.kind === "all" ? (
                  <>
                    <p>Библиотека пуста.</p>
                    <button className="small" onClick={addFolder}>
                      + Добавить папку с музыкой
                    </button>
                    <p className="hint">или перетащите аудиофайл прямо на деку</p>
                  </>
                ) : search.trim() ? (
                  searchLink ? null : <p>Ничего не найдено</p>
                ) : isAutomix ? (
                  <p className="hint">Перетащите сюда треки или выберите «В Automix» в меню трека — они сыграют сверху вниз</p>
                ) : source.kind === "list" ? (
                  <p className="hint">Перетащите сюда треки или выберите «Добавить в плейлист» в меню трека</p>
                ) : source.kind === "smart" && source.id === "compatible" && !(refBpm && refKey) ? (
                  <p className="hint">Загрузите трек с BPM и тональностью — здесь появятся подходящие к нему</p>
                ) : Object.values(quick).some(Boolean) ? (
                  <p>Ничего не осталось после быстрых фильтров</p>
                ) : (
                  <p>Пусто</p>
                )}
              </div>
            ) : (
              <div style={{ height: rows.length * row, position: "relative" }}>
                {rows.slice(first, last).map((r, k) => {
                  const { t } = r;
                  const i = first + k;
                  const bpmMatch = reference?.bpm && t.bpm && Math.abs(t.bpm / reference.bpm - 1) < 0.04;
                  const keyMatch = reference?.camelot && keysCompatible(t.camelot, reference.camelot);
                  const played = t.lastPlayed != null && t.lastPlayed >= sessionStart;
                  const cls = [
                    "tr",
                    picked.has(t.path) && "selected",
                    selected === t.path && "cursor",
                    i % 2 && "odd",
                    !t.analyzed && "raw",
                    played && source.kind !== "history" && "played",
                    r.missing && "missing",
                    dropBefore === t.path && "drop-before",
                    t.color && "colored",
                  ]
                    .filter(Boolean)
                    .join(" ");
                  return (
                    <div
                      key={`${t.path}#${r.pos}`}
                      data-row={t.path}
                      className={cls}
                      style={{ top: i * row, ...(t.color ? ({ "--row-color": t.color } as React.CSSProperties) : {}) }}
                      onPointerDown={(e) => {
                        if (e.button === 0) pick(e, t);
                        startDrag(e, t);
                      }}
                      onContextMenu={(e) => openMenu(e, t)}
                      onDoubleClick={() => !r.missing && loadToFreeDeck(t.path)}
                      title={
                        r.missing
                          ? `Нет в библиотеке: ${t.path}`
                          : [t.path, t.rating ? "★".repeat(t.rating) : "", t.comment, played ? "Уже звучал сегодня" : ""].filter(Boolean).join("\n")
                      }
                    >
                      {ordered && <span className="td c-pos">{r.played != null ? clock(r.played) : r.pos + 1}</span>}
                      <span className="td c-title">{t.title}</span>
                      <span className="td c-artist">{t.artist}</span>
                      <span className={`td c-bpm ${bpmMatch ? "match" : ""}`}>{t.bpm ? formatBpm(t.bpm) : ""}</span>
                      <span className={`td c-key ${keyMatch ? "match" : ""}`}>{t.camelot ?? t.key ?? ""}</span>
                      <span className="td c-time">{t.duration ? formatTime(t.duration) : ""}</span>
                      <span className="td c-genre">{t.genre}</span>
                      <span className="td c-load">
                        {!r.missing &&
                          shownDecks(fourDecks).map((d) => (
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
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
      {editing?.kind === "tags" && <TagEditor paths={editing.paths} onClose={() => useStore.setState({ editing: null })} />}
      {editing?.kind === "poi" && <PoiEditor path={editing.path} onClose={() => useStore.setState({ editing: null })} />}
      {editing?.kind === "lyrics" && <LyricsEditor path={editing.path} onClose={() => useStore.setState({ editing: null })} />}
      {editing?.kind === "clean" && <TrackCleaner path={editing.path} onClose={() => useStore.setState({ editing: null })} />}
      {editing?.kind === "video" && <VideoEditor key={editing.path} path={editing.path} onClose={() => useStore.setState({ editing: null })} />}
      {editing?.kind === "transition" && (
        <TransitionEditor from={editing.from} to={editing.to} onClose={() => useStore.setState({ editing: null })} />
      )}
    </section>
  );
}

/** Narrow rows by the quick filters (against the deck being mixed into). */
function quickFilter(rows: Row[], q: QuickFilters, ref: Reference | null): Row[] {
  if (!q.bpm && !q.key && !q.fresh) return rows;
  const since = Date.now() / 1000 - SESSION_SECS;
  return rows.filter(({ t }) => {
    if (q.bpm && !(ref?.bpm && t.bpm && Math.abs(t.bpm / ref.bpm - 1) < 0.04)) return false;
    if (q.key && !(ref?.camelot && keysCompatible(t.camelot, ref.camelot))) return false;
    if (q.fresh && t.lastPlayed != null && t.lastPlayed >= since) return false;
    return true;
  });
}

/** Toggle chips for the quick filters. */
function QuickChips({ hasRef }: { hasRef: boolean }) {
  const quick = useStore((s) => s.quick);
  const toggle = (k: keyof QuickFilters) => useStore.setState({ quick: { ...quick, [k]: !quick[k] } });
  const chips: { k: keyof QuickFilters; label: string; title: string; needsRef: boolean }[] = [
    { k: "bpm", label: "≈ BPM", title: "Только с темпом в пределах 4% от играющей деки", needsRef: true },
    { k: "key", label: "Тон", title: "Только с тональностью, совместимой с играющей декой", needsRef: true },
    { k: "fresh", label: "Не звучали", title: "Скрыть треки, которые уже звучали в этой сессии", needsRef: false },
  ];
  return (
    <div className="quick-chips">
      {chips.map((c) => (
        <button
          key={c.k}
          className={`chip ${quick[c.k] ? "on" : ""}`}
          title={c.needsRef && !hasRef ? `${c.title} (сначала загрузите трек)` : c.title}
          onClick={() => toggle(c.k)}
        >
          {c.label}
        </button>
      ))}
    </div>
  );
}

/** Put files in the Automix queue and say how it went. */
function automixAdd(paths: string[], next: boolean) {
  const st = useStore.getState();
  api.automixAdd(paths, next).then(
    (n) => st.notify(next ? `Automix: следующим — ${paths.length > 1 ? tracksLabel(paths.length) : "трек"}` : n ? `Automix: +${n}` : "Уже в Automix"),
    (e) => st.notify(String(e)),
  );
}

/** Put songs in the karaoke queue (the singer's name is typed there). */
function karaokeAdd(paths: string[]) {
  const st = useStore.getState();
  api.karaokeAdd(paths, "", false).then(
    () => st.notify(`Караоке: ${paths.length > 1 ? tracksLabel(paths.length) : "песня"} в очереди — впишите имя певца`),
    (e) => st.notify(String(e)),
  );
}

const MODE_NAMES: Record<AutomixMode, string> = { smart: "Сведение", fade: "Плавно", cut: "Подряд" };
const FIT_TITLE = "Длина сведения по длине аутро и интро треков, 8–64 доли";

/** Automix controls above its queue. */
function AutomixBar({ queued }: { queued: number }) {
  const am = useStore((s) => s.automix);
  const fail = (e: unknown) => useStore.getState().notify(String(e));
  const [now, setNow] = useState(0);
  useEffect(() => {
    if (!am?.on) return;
    const t = window.setInterval(() => setNow(performance.now()), 500);
    return () => window.clearInterval(t);
  }, [am?.on]);
  if (!am) return null;
  const s = am.settings;
  const set = (patch: Partial<AutomixSettings>) => api.automixSettings({ ...s, ...patch }).then(() => useStore.setState({ automix: { ...am, settings: { ...s, ...patch } } }), fail);

  let status = "Выключен";
  if (am.on) {
    if (am.mixing) status = "Сведение…";
    else if (am.deck != null && am.mixAt != null) {
      const d = live.status?.decks[am.deck];
      const left = d && d.playing ? (am.mixAt - trackPosition(am.deck, now || performance.now())) / (1 + d.tempo) : null;
      status =
        left == null
          ? `Дека ${DECK_NAMES[am.deck]} на паузе`
          : queued
            ? `Дека ${DECK_NAMES[am.deck]} · переход через ${formatTime(Math.max(0, left))}${am.mixBars != null ? ` · ${barsLabel(am.mixBars * 4)}` : ""}`
            : `Дека ${DECK_NAMES[am.deck]} · последний трек`;
    } else status = "Загружаю…";
  }
  return (
    <div className="automix-bar">
      <button
        className={`small ${am.on ? "" : "primary"}`}
        disabled={!am.on && !queued}
        onClick={() => (am.on ? api.automixStop() : api.automixStart()).catch(fail)}
        title={am.on ? "Остановить: деки доиграют как есть" : "Играть очередь сверху вниз"}
      >
        {am.on ? "■ Стоп" : "▶ Automix"}
      </button>
      <select value={s.mode} onChange={(e) => set({ mode: e.target.value as AutomixMode })} title="Как трек переходит в следующий">
        {(Object.keys(MODE_NAMES) as AutomixMode[]).map((m) => (
          <option key={m} value={m}>
            {MODE_NAMES[m]}
          </option>
        ))}
      </select>
      {s.mode === "smart" && (
        <select
          value={s.fit ? "fit" : s.beats}
          onChange={(e) => set(e.target.value === "fit" ? { fit: true } : { fit: false, beats: Number(e.target.value) })}
          title={s.fit ? FIT_TITLE : "Длина сведения"}
        >
          <option value="fit" title={FIT_TITLE}>
            по трекам
          </option>
          {[8, 16, 32, 64].map((b) => (
            <option key={b} value={b}>
              {b} долей
            </option>
          ))}
        </select>
      )}
      {s.mode === "smart" && (
        <label
          className="amx-phrases"
          title="Начинать переход на границе фразы в аутро и заводить следующий трек так, чтобы его дроп пришёлся на конец перехода"
        >
          <input type="checkbox" checked={s.phrases} onChange={(e) => set({ phrases: e.target.checked })} />
          по фразам
        </label>
      )}
      {s.mode === "fade" && (
        <select value={s.fadeSecs} onChange={(e) => set({ fadeSecs: Number(e.target.value) })} title="Длина перехода">
          {[2, 4, 8, 12, 16, 24].map((v) => (
            <option key={v} value={v}>
              {v} с
            </option>
          ))}
        </select>
      )}
      <button className="small" disabled={!am.on || am.mixing || !queued} onClick={() => api.automixSkip().catch(fail)} title="Начать переход сейчас">
        Следующий ⏭
      </button>
      <span className={`automix-status ${am.on ? "on" : ""}`}>{status}</span>
    </div>
  );
}

/** Add files to a playlist and say how it went. */
function addToList(id: number, paths: string[]) {
  const st = useStore.getState();
  const name = st.lists.find((l) => l.id === id)?.name ?? "плейлист";
  api.listAdd(id, paths).then(
    (n) => st.notify(n ? `«${name}»: +${n}` : `Уже в «${name}»`),
    (e) => st.notify(String(e)),
  );
}

/** The file on the deck Automix plays from, or on a playing deck. */
function playingPath(): string | null {
  const s = useStore.getState();
  const deck = s.automix?.deck ?? s.status?.decks.findIndex((d) => d.playing) ?? -1;
  return (deck != null && deck >= 0 && s.decks[deck]?.meta?.path) || null;
}

/** Links the selected tracks after a deck's track. */
function linkMenu(paths: string[], count: string | undefined): MenuItem {
  const st = useStore.getState();
  const loaded = shownDecks(st.fourDecks).flatMap((d) => {
    const m = st.decks[d].meta;
    return m && deckTrack(d) ? [{ d, m }] : [];
  });
  return {
    label: "Связать с треком на деке…",
    hint: count,
    disabled: !loaded.length,
    sub: loaded.map(({ d, m }) => ({
      label: `Дека ${DECK_NAMES[d]}: ${m.title || fileTitle(m.path)}`,
      disabled: paths.every((p) => p === m.path),
      onClick: () => linkTracks(m.path, paths),
    })),
  };
}

/** What can be done with the selected tracks (`paths`, in order). In the
 * Automix queue, `from` is the track the one picked is mixed from. */
function trackMenu(paths: string[], listId: number | null, from?: string | null): MenuItem[] {
  const one = paths.length === 1 ? paths[0] : null;
  const st = useStore.getState();
  const fail = (e: unknown) => st.notify(String(e));
  const count = paths.length > 1 ? String(paths.length) : undefined;
  const side = st.lists.find((l) => l.kind === "sidelist");
  return [
    ...shownDecks(st.fourDecks).map((d) => ({
      label: `На деку ${DECK_NAMES[d]}`,
      disabled: !one,
      onClick: () => one && st.loadTrack(d, one),
    })),
    ...(from !== undefined
      ? [
          {
            label: "Переход сюда…",
            separator: true,
            disabled: !one || !from,
            onClick: () => one && from && useStore.setState({ editing: { kind: "transition", from, to: one } }),
          },
        ]
      : [
          {
            label: "В Automix",
            hint: count,
            separator: true,
            onClick: () => automixAdd(paths, false),
          },
          { label: "Играть следующим", hint: count, onClick: () => automixAdd(paths, true) },
        ]),
    { label: "В караоке", hint: count, onClick: () => karaokeAdd(paths) },
    linkMenu(paths, count),
    {
      label: "В Sidelist",
      hint: count,
      separator: true,
      disabled: !side || listId === side.id,
      onClick: () => side && addToList(side.id, paths),
    },
    {
      label: "Добавить в плейлист",
      sub: [
        ...st.lists
          .filter((l) => l.kind === "playlist")
          .map((l) => ({ label: l.name, disabled: l.id === listId, onClick: () => addToList(l.id, paths) })),
        {
          label: "+ Новый плейлист",
          separator: st.lists.some((l) => l.kind === "playlist"),
          onClick: async () => {
            const taken = new Set(st.lists.map((l) => l.name));
            let name = "Новый плейлист";
            for (let i = 2; taken.has(name); i++) name = `Новый плейлист ${i}`;
            const id = await api.listCreate(name).catch(fail);
            if (typeof id === "number") addToList(id, paths);
          },
        },
      ],
    },
    ...(listId != null
      ? [
          {
            label: "Убрать из списка",
            hint: count,
            danger: true,
            onClick: () => api.listRemove(listId, paths).catch(fail),
          },
        ]
      : []),
    {
      label: "Теги…",
      hint: count,
      separator: true,
      onClick: () => useStore.setState({ editing: { kind: "tags", paths } }),
    },
    {
      label: "Точки трека…",
      disabled: !one,
      onClick: () => one && useStore.setState({ editing: { kind: "poi", path: one } }),
    },
    {
      label: "Текст песни…",
      disabled: !one,
      onClick: () => one && useStore.setState({ editing: { kind: "lyrics", path: one } }),
    },
    {
      label: "Очистка трека…",
      disabled: !one,
      onClick: () => one && useStore.setState({ editing: { kind: "clean", path: one } }),
    },
    {
      label: "Видеоредактор…",
      disabled: !one,
      onClick: () => one && useStore.setState({ editing: { kind: "video", path: one } }),
    },
    {
      label: "Анализировать",
      hint: count,
      disabled: !!st.analyze?.running,
      onClick: () => api.analyze(paths).catch(fail),
    },
    ...vocalMenu(paths),
    {
      label: IS_MAC ? "Показать в Finder" : "Показать в Проводнике",
      disabled: !one,
      onClick: () => one && api.reveal(one).catch(fail),
    },
  ];
}

/** The clean voice of these tracks, ready before they are played: only where
 * the network is there and the decks take it. */
function vocalMenu(paths: string[]): MenuItem[] {
  const st = useStore.getState();
  const { status } = useNeural.getState();
  if (!status || !vocalOn(status) || st.stemsMode === "off") return [];
  const known = new Map(st.library.tracks.map((t) => [t.path, t.duration]));
  // (A track the library does not know: the app looks at it itself.)
  const secs = paths.map((p) => known.get(p) ?? 0);
  return [
    {
      label: "Подготовить чистый вокал",
      ...prepareMenu(secs),
      onClick: () =>
        api.neuralPrepare(paths).then(
          () => notifyNeural(prepareNote(secs, status)),
          (e) => st.notify(String(e)),
        ),
    },
  ];
}

/** Tracks currently shown in the browser, in order (for keyboard navigation). */
export let visibleTracks: LibraryTrack[] = [];

/** Load into the first deck on screen that is not playing: A, B, then C, D. */
export function loadToFreeDeck(path: string) {
  const ds = live.status?.decks ?? [];
  const st = useStore.getState();
  const deck = shownDecks(st.fourDecks).find((d) => !ds[d]?.playing);
  if (deck === undefined) {
    st.notify(st.fourDecks ? "Все деки играют — поставьте одну на паузу" : "Обе деки играют — поставьте одну на паузу");
    return;
  }
  st.loadTrack(deck, path);
}

export function DragGhost() {
  const drag = useStore((s) => s.drag);
  if (!drag) return null;
  return (
    <div className="drag-ghost" style={{ left: drag.x + 12, top: drag.y + 8 }}>
      {drag.paths.length > 1
        ? tracksLabel(drag.paths.length)
        : `${drag.track.artist ? `${drag.track.artist} — ` : ""}${drag.track.title}`}
    </div>
  );
}
