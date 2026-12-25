import { useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { ask, open as openFile } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { beatLen, nearestBeat, type Grid } from "../lib/clean";
import { EditorClock } from "../lib/editorClock";
import { formatPoint, formatTime, parseTime } from "../lib/format";
import { useAnimationFrame, useCanvas, useEscape } from "../lib/hooks";
import {
  blankText,
  change,
  CLIP_FILES,
  copyOf,
  draftOf,
  endAt,
  fileName,
  grabAt,
  guideAt,
  hitAt,
  MAX_TEXT,
  MOST,
  moveBy,
  newClip,
  newImage,
  newText,
  nudge,
  OUTLINE,
  PICTURE_FILES,
  redo,
  reorder,
  rest,
  roughSize,
  sameList,
  select,
  sized,
  SIZES,
  spanAt,
  spot,
  startAt,
  takeDrops,
  tickStep,
  undo,
  withCursor,
  withItem,
  zoomed,
  type Draft,
  type Span,
} from "../lib/overlayEdit";
import { pal } from "../lib/palette";
import { DECK_NAMES, live, shownDecks, trackPosition, useStore } from "../lib/store";
import type { Overlay, OverlayAnim, OverlayFill, OverlayFont, OverlayInfo, OverlayMedia, PoiInfo } from "../lib/types";
import { useVideo } from "../video/feed";
import { CLIPS, crowdedAt, dragged, frameBox, lanes, MIN_LEN } from "../video/overlay";
import { Stage } from "../video/stage";
import { NumberField } from "./NumberField";
import { drawBands } from "./waveDraw";

const IS_MAC = navigator.userAgent.includes("Mac");
const MOD = IS_MAC ? "⌘" : "Ctrl+";

const NAMES: Record<Overlay["kind"], string> = { text: "Надпись", image: "Картинка", video: "Клип" };
const ANIMS: [OverlayAnim, string][] = [
  ["none", "Нет"],
  ["rise", "Снизу"],
  ["slide", "Сбоку"],
  ["zoom", "Рост"],
  ["type", "Печать"],
];
const FONTS: [OverlayFont, string][] = [
  ["sans", "Обычный"],
  ["serif", "С засечками"],
  ["display", "Крупный"],
  ["mono", "Моноширинный"],
];
const FILLS: [OverlayFill, string][] = [
  ["loop", "По кругу"],
  ["hold", "Замереть"],
  ["stretch", "Растянуть"],
];
const SPOTS = ["Слева вверху", "Вверху", "Справа вверху", "Слева", "По центру", "Справа", "Слева внизу", "Внизу", "Справа внизу"];
/** Corners of the selected item: across, down. */
const CORNERS = [
  [0, 0],
  [1, 0],
  [1, 1],
  [0, 1],
];

/** Heights on the time line, px. */
const LANE = 20;
const RULER = 14;
/** A press becomes a drag after this many px. */
const SLACK = 3;
/** An item sticks to a guide nearer than this, px. */
const STICK = 7;

/** What is known of a file: a clip's length (a picture: 0), or why it is not shown. */
type Known = number | "missing" | "bad";

const badFile = (kind: OverlayMedia["kind"]) => (kind === "video" ? "Система не открывает этот клип (кодек)" : "Картинка не открывается");

/** Open a file as the screen would: a clip's length, or 0 for a picture. */
function probe(kind: OverlayMedia["kind"], path: string): Promise<number> {
  const src = convertFileSrc(path);
  if (kind === "image") {
    const img = new Image();
    img.src = src;
    return img.decode().then(() => 0);
  }
  return new Promise((resolve, reject) => {
    const v = document.createElement("video");
    const done = (secs: number) => {
      clearTimeout(timer);
      v.onloadedmetadata = v.onerror = null;
      v.removeAttribute("src");
      v.load();
      if (secs > 0 && Number.isFinite(secs)) resolve(secs);
      else reject(new Error("no picture"));
    };
    const timer = setTimeout(() => done(0), 15000);
    v.muted = true;
    v.preload = "metadata";
    v.onloadedmetadata = () => done(v.videoWidth > 0 ? v.duration : 0);
    v.onerror = () => done(0);
    v.src = src;
  });
}

/** An answer about a file, or word that there is none: a disk that is gone may
 * keep silent for minutes, and saving waits for this. */
function inTime<T>(answer: Promise<T>, path: string): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(`Файл не отвечает: ${fileName(path)}`), 15000);
    answer.then(resolve, reject).finally(() => clearTimeout(timer));
  });
}

type StageDrag = { i: number; x: number; y: number; from: Overlay; mark: string; moved: boolean } & ({ kind: "move" } | { kind: "size"; cx: number; cy: number; far: number });
type BarDrag = { kind: "cursor" } | { kind: "bar"; i: number; part: "move" | "start" | "end"; from: Overlay; x: number; off: number; mark: string; moved: boolean };

let marks = 0;

/** The deck that holds the track now (an emptied one keeps its name in the store). */
function deckWith(path: string): number {
  return useStore.getState().decks.findIndex((d, i) => {
    const now = live.status?.decks[i];
    return d.meta?.path === path && !!now?.loaded && now.trackId === d.trackId;
  });
}

/**
 * The video editor: texts, pictures and clips over a track's picture, each
 * at its time and place. Kept beside the track in the app's data; the files
 * themselves are not touched. The screen shows them once they are saved.
 */
export function VideoEditor({ path, onClose }: { path: string; onClose: () => void }) {
  const notify = useStore((s) => s.notify);
  const fourDecks = useStore((s) => s.fourDecks);
  const library = useStore((s) => s.library);
  const track = useMemo(() => library.tracks.find((t) => t.path === path), [library, path]);
  const hidden = useVideo((s) => !s.settings.overlays);
  const [info, setInfo] = useState<PoiInfo | null>(null);
  const [over, setOver] = useState<OverlayInfo | null>(null);
  const [draft, setDraft] = useState<Draft>(() => draftOf([]));
  const [files, setFiles] = useState<Record<string, Known>>({});
  const [snap, setSnap] = useState(true);
  const [win, setWin] = useState<Span>({ start: 0, len: 16, away: false });
  const [busy, setBusy] = useState(false);
  /** Files being opened: from a slow disk that takes a while. */
  const [opening, setOpening] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [clock] = useState(
    () =>
      new EditorClock({
        now: () => performance.now(),
        status: () => live.status,
        deck: () => deckWith(path),
        position: trackPosition,
        send: (deck, action) => api.deck(deck, action),
      }),
  );
  const [run, setRun] = useState(() => clock.state());
  const box = useRef<HTMLDivElement>(null);
  const words = useRef<HTMLTextAreaElement>(null);
  /** A new text: its words are to be typed at once. */
  const typeNow = useRef(false);
  const asking = useRef(false);
  /** The window is open: what a file was opened for is still there. */
  const here = useRef(true);
  const wave = useRef<Uint8Array | null>(null);
  const stage = useRef<Stage | null>(null);
  const picture = useRef<HTMLCanvasElement>(null);
  const layer = useRef<HTMLDivElement>(null);
  /** Over the picture: takes the pointer, holds the frame of the selected item. */
  const hands = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLDivElement>(null);
  const guides = useRef<(HTMLElement | null)[]>([null, null]);
  const stuck = useRef<[number | null, number | null]>([null, null]);
  const stageDrag = useRef<StageDrag | null>(null);
  const barDrag = useRef<BarDrag | null>(null);
  const laneBox = useRef<HTMLDivElement>(null);

  const { list, sel } = draft;
  const item = list[sel] as Overlay | undefined;
  const dur = info?.duration ?? 0;
  const grid: Grid = info?.grid ?? null;
  const changed = !!over && !sameList(list, over.overlays);
  const unsaved = changed || opening > 0;
  const lane = useMemo(() => lanes(list), [list]);
  const rows = list.length ? Math.max(...lane) + 1 : 0;
  const ready = !!info && !!over;
  /** From when each clip has no room on the screen, null: it always has. */
  const crowd = useMemo(() => list.map((_, i) => crowdedAt(list, i, (o) => typeof files[o.path] !== "string")), [list, files]);
  const view = useRef({ list, sel, lane, info, win, files, ready, busy });
  view.current = { list, sel, lane, info, win, files, ready, busy };

  // ---------------------------------------------------------- opening --

  useEffect(() => {
    let alive = true;
    Promise.all([api.poiGet(path), api.overlaysGet(path)]).then(
      ([i, o]) => {
        if (!alive) return;
        clock.duration = i.duration;
        setInfo(i);
        setOver(o);
        setError(o.note ?? null);
        setDraft(draftOf(o.overlays));
        setFiles(Object.fromEntries(o.missing.map((f) => [f, "missing"])));
        setWin({ start: 0, len: i.duration || 16, away: false });
        if (i.waveformRate) api.trackWaveform(path).then((w) => alive && (wave.current = w), () => {});
      },
      (e) => alive && setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [path, clock]);

  useEffect(() => {
    here.current = true;
    return () => void (here.current = false);
  }, []);

  // Keys work from the start.
  useEffect(() => box.current?.focus(), []);

  // The picture: the track's own film or what stands for it, by this clock.
  useEffect(() => {
    if (!over) return;
    const st = new Stage(picture.current!, layer.current!, { solo: { media: over.media, clock: () => clock.read(), deck: () => deckWith(path) } });
    // Nothing of what the screen adds to it, and the drafts always.
    st.setSettings({ ...useVideo.getState().settings, fx: [], lyrics: false, titles: false, singers: false, overlays: true });
    stage.current = st;
    return () => {
      st.destroy();
      stage.current = null;
    };
  }, [over, path, clock]);
  useEffect(() => stage.current?.soloLayer?.set(list), [list, over]);

  // Whether the files open, each asked once; a clip's length.
  const asked = useRef(new Set<string>());
  useEffect(() => {
    for (const o of list) {
      if (o.kind === "text" || o.path in view.current.files || asked.current.has(o.path)) continue;
      asked.current.add(o.path);
      probe(o.kind, o.path).then(
        (secs) => setFiles((f) => ({ ...f, [o.path]: secs })),
        () => setFiles((f) => ({ ...f, [o.path]: "bad" })),
      );
    }
  }, [list]);

  // The deck and the cursor; the time line goes with the cursor.
  const refresh = () => {
    const now = clock.state();
    setRun((was) => (was.deck === now.deck && was.mode === now.mode && was.follows === now.follows && was.playing === now.playing ? was : now));
  };
  const beat = useRef(() => {});
  beat.current = () => {
    refresh();
    const { at, playing } = clock.read();
    if (playing && !barDrag.current) setWin((w) => withCursor(w, at, dur));
  };
  /** The time line goes with the cursor again, wherever it was moved. */
  const toCursor = () => setWin((w) => withCursor({ ...w, away: false }, clock.read().at, dur));
  useEffect(() => {
    const id = window.setInterval(() => beat.current(), 100);
    return () => window.clearInterval(id);
  }, []);

  // --------------------------------------------------------- changing --

  const edit = (next: Overlay[], select?: number, mark: string | null = null) => {
    setError(null);
    setDraft((d) => change(d, next, select ?? d.sel, mark));
  };
  /** The item `i` becomes what `to` makes of it; `mark`: a change that goes on. */
  const put = (i: number, to: (o: Overlay) => Overlay, mark: string | null = null) => {
    setDraft((d) => (d.list[i] ? change(d, d.list.map((o, k) => (k === i ? to(o) : o)), i, mark) : d));
  };
  const settle = () => setDraft(rest);
  const go = (t: number) => {
    clock.moveTo(t);
    refresh();
  };
  const play = () => {
    if (!ready) return;
    if (!clock.read().playing) toCursor();
    clock.toggle();
    refresh();
  };
  const snapTo = (t: number) => (!snap ? t : grid ? nearestBeat(t, grid) : Math.round(t * 10) / 10);

  /** The cursor put into an item, past its fade, and where that begins: what
   * is added next begins there too, not at the beat after it. */
  const shown = useRef<{ at: number; start: number } | null>(null);
  const goInto = (o: Overlay) => {
    go(Math.min(o.start + o.fadeIn, (o.start + o.end) / 2));
    shown.current = { at: clock.read().at, start: o.start };
  };
  /** Where a new item begins. */
  const startNow = () => {
    const t = clock.read().at;
    return shown.current && Math.abs(shown.current.at - t) < 1e-3 ? shown.current.start : snapTo(t);
  };
  /** Add an item over the `i`th and show it: at its own start it is not seen
   * yet. (While the track plays it gets there by itself.) */
  const add = (o: Overlay, i = view.current.list.length) => {
    setDraft((d) => change(d, [...d.list.slice(0, i), o, ...d.list.slice(i)], i));
    const { at, playing } = clock.read();
    if (!playing && (at < o.start + o.fadeIn || at >= o.end)) goInto(o);
    setWin((w) => withItem(w, o, clock.read().at, dur));
  };

  /** Select an item and bring it onto the screen. */
  const pick = (i: number) => {
    setDraft((d) => select(d, i));
    const o = list[i];
    if (!o) return;
    const t = clock.read().at;
    if (t < o.start || t >= o.end) goInto(o);
    setWin((w) => withItem(w, o, clock.read().at, dur));
  };

  const full = () => {
    if (list.length < MOST) return false;
    setError(`Больше ${MOST} вставок на трек не поместится`);
    return true;
  };
  const addText = () => {
    if (!ready || full()) return;
    typeNow.current = true;
    setError(null);
    add(newText(startNow(), dur));
  };
  useEffect(() => {
    if (!typeNow.current || !words.current) return;
    typeNow.current = false;
    words.current.focus();
    words.current.select();
  });

  /** Whether a chosen file will do, and how long it is; null: the window was
   * closed meanwhile, and nothing is to be done with it (nor with the deck). */
  const openMedia = async (path: string, want?: OverlayMedia["kind"]) => {
    setOpening((n) => n + 1);
    try {
      const { kind } = await inTime(api.overlayMedia(path), path);
      if (want && kind !== want) throw kind === "video" ? "Это клип, а нужна картинка" : "Это картинка, а нужен клип";
      const secs = await inTime(probe(kind, path), path).catch(() => Promise.reject(`${badFile(kind)}: ${fileName(path)}`));
      if (!here.current) return null;
      setFiles((f) => ({ ...f, [path]: secs }));
      return { kind, secs };
    } finally {
      setOpening((n) => n - 1);
    }
  };
  /** Files chosen or dropped, one after another; `where`: on the picture. */
  const addFiles = async (paths: string[], start = startNow(), where?: { x: number; y: number }) => {
    if (!view.current.ready || view.current.busy) return;
    setError(null);
    for (const p of paths) {
      if (!here.current) return;
      if (view.current.list.length >= MOST) return setError(`Больше ${MOST} вставок на трек не поместится`);
      try {
        const got = await openMedia(p);
        if (got) add(got.kind === "video" ? newClip(p, got.secs, start, dur) : { ...newImage(p, start, dur), ...where });
      } catch (e) {
        setError(String(e));
      }
    }
  };
  const choose = async (kind: OverlayMedia["kind"], multiple: boolean) => {
    const clip = kind === "video";
    const got = await openFile({
      multiple,
      directory: false,
      title: clip ? "Видеоклип" : "Картинка",
      filters: [{ name: clip ? "Видеоклипы" : "Картинки", extensions: clip ? CLIP_FILES : PICTURE_FILES }],
    });
    return got == null ? [] : [got].flat();
  };
  const addChosen = async (kind: OverlayMedia["kind"]) => {
    if (!ready || full()) return;
    const start = startNow();
    await addFiles(await choose(kind, true), start);
  };
  /** Another file for the item; one that is lost is lost in all its places. */
  const replace = async (o: Overlay) => {
    if (o.kind === "text") return;
    const at = sel;
    const lost = files[o.path] === "missing";
    const [to] = await choose(o.kind, false);
    if (!to || !here.current) return;
    try {
      const got = await openMedia(to, o.kind);
      if (!got) return;
      const { secs } = got;
      setError(null);
      // (It may be back where it was: then nothing in the list changes.)
      stage.current?.soloLayer?.retry(to);
      setDraft((d) =>
        change(
          d,
          d.list.map((x, k) => {
            if (x.kind === "text" || x.path !== o.path || !(lost || k === at)) return x;
            return x.kind === "video" ? { ...x, path: to, from: x.from < secs ? x.from : 0 } : { ...x, path: to };
          }),
        ),
      );
    } catch (e) {
      setError(String(e));
    }
  };

  const copy = () => {
    if (!item || full()) return;
    setError(null);
    add(copyOf(item, startNow(), dur), sel + 1);
  };
  const remove = () => {
    if (item) edit(list.filter((_, k) => k !== sel), -1);
  };
  const raise = (by: 1 | -1) => list[sel + by] && edit(reorder(list, sel, by), sel + by);

  // Files dropped on the window: at the time or the place under the pointer.
  const drop = useRef((_paths: string[], _x: number, _y: number) => {});
  drop.current = (paths, x, y) => {
    const on = document.elementFromPoint(x, y);
    if (on?.closest(".ve-time")) return void addFiles(paths, snapTo(Math.max(0, timeAt(x))));
    const r = on?.closest(".ve-hands")?.getBoundingClientRect();
    void addFiles(paths, undefined, r && { x: Math.round(((x - r.left) / r.width) * 1e4) / 1e4, y: Math.round(((y - r.top) / r.height) * 1e4) / 1e4 });
  };
  useEffect(() => takeDrops((paths, x, y) => drop.current(paths, x, y)), []);

  // -------------------------------------------------- saving, leaving --

  const save = async () => {
    const blank = blankText(list);
    if (blank >= 0) {
      pick(blank);
      typeNow.current = true;
      setError("Надпись пустая: впишите текст или удалите её");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await api.overlaysSave(path, list);
      notify(list.length ? "Вставки сохранены" : "Вставки убраны");
      onClose();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };
  const leave = async () => {
    if (busy || asking.current) return;
    if (unsaved) {
      asking.current = true;
      const sure = await ask("Закрыть без сохранения?", { title: "Видеоредактор", kind: "warning" }).finally(() => (asking.current = false));
      if (!sure) return;
    }
    onClose();
  };
  // Escape in a field only leaves the field.
  useEscape(true, box, () => {
    if (document.activeElement?.matches("textarea, input.text-input")) box.current?.focus();
    else void leave();
  });

  // ------------------------------------------------------------- keys --

  const key = useRef((_e: KeyboardEvent): boolean => false);
  key.current = (e) => {
    const t = e.target as HTMLElement | null;
    const field = t?.closest?.("input, select, textarea");
    const typing = !!field?.matches("textarea, input.text-input");
    // Not in the middle of a drag, nor of saving.
    if (busy || stageDrag.current || barDrag.current?.kind === "bar") return true;
    if (e.altKey) return false;
    if (e.metaKey || e.ctrlKey) {
      if (typing) return false;
      if (e.code === "KeyZ") setDraft(e.shiftKey ? redo : undo);
      else if (e.code === "KeyY") setDraft(redo);
      else if (e.code === "KeyD") !e.repeat && copy();
      else return false;
      return true;
    }
    if (field) return false;
    if (e.code.startsWith("Arrow")) setDraft((d) => nudge(d, e.code, e.shiftKey, e.repeat) ?? d);
    else if (e.code === "Space") {
      // A button reached with Tab is pressed by it.
      if (t?.matches?.("button:focus-visible")) return e.stopPropagation(), false;
      if (!e.repeat) play();
    } else if (e.code === "Delete" || e.code === "Backspace") remove();
    else return false;
    return true;
  };
  // Before the app's own keys see them: Space there plays a deck.
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (!key.current(e)) return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", down, true);
    return () => window.removeEventListener("keydown", down, true);
  }, []);

  // ------------------------------------------------------ the picture --

  /** The 16:9 frame the items are placed in, on the page. */
  const frameNow = () => {
    const r = hands.current!.getBoundingClientRect();
    const f = frameBox(r.width, r.height);
    return { left: r.left, top: r.top, x: f.x, y: f.y, w: f.w, h: f.h };
  };
  const rects = () => list.map((_, i) => stage.current?.soloLayer?.rect(i) ?? null);

  useAnimationFrame(() => {
    const [box, el] = [hands.current, frame.current];
    if (!box || !el) return;
    const r = view.current.sel >= 0 ? stage.current?.soloLayer?.rect(view.current.sel) : null;
    el.hidden = !r;
    if (r) {
      // Kept on the picture, or its corners could not be taken.
      const f = box.getBoundingClientRect();
      const left = Math.max(0, r.left - f.left);
      const top = Math.max(0, r.top - f.top);
      el.style.left = `${left}px`;
      el.style.top = `${top}px`;
      el.style.width = `${Math.max(8, Math.min(f.width, r.right - f.left) - left)}px`;
      el.style.height = `${Math.max(8, Math.min(f.height, r.bottom - f.top) - top)}px`;
    }
    guides.current.forEach((g, k) => {
      const v = stuck.current[k];
      if (!g) return;
      g.hidden = v == null;
      if (v != null) g.style[k ? "top" : "left"] = `${v * 100}%`;
    });
  });

  const onStageDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const corner = (e.target as HTMLElement).closest("[data-corner]");
    const i = corner ? sel : hitAt(rects(), e.clientX, e.clientY);
    setDraft((d) => select(d, i));
    if (i < 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const from = list[i];
    const start = { i, x: e.clientX, y: e.clientY, from, mark: `stage ${++marks}`, moved: false };
    if (!corner) return void (stageDrag.current = { kind: "move", ...start });
    const f = frameNow();
    const cx = f.left + f.x + from.x * f.w;
    const cy = f.top + f.y + from.y * f.h;
    stageDrag.current = { kind: "size", ...start, cx, cy, far: Math.max(4, Math.hypot(e.clientX - cx, e.clientY - cy)) };
  };
  const onStageMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = stageDrag.current;
    if (!d) {
      if (!e.buttons) e.currentTarget.style.cursor = hitAt(rects(), e.clientX, e.clientY) >= 0 ? "move" : "";
      return;
    }
    const [dx, dy] = [e.clientX - d.x, e.clientY - d.y];
    if (!d.moved && Math.hypot(dx, dy) < SLACK) return;
    d.moved = true;
    if (d.kind === "size") return put(d.i, () => sized(d.from, (d.from.size * Math.hypot(e.clientX - d.cx, e.clientY - d.cy)) / d.far), d.mark);
    const f = frameNow();
    const to = moveBy(d.from, dx / f.w, dy / f.h);
    // With Alt it goes past the guides.
    stuck.current = e.altKey ? [null, null] : [guideAt(to.x, STICK / f.w), guideAt(to.y, STICK / f.h)];
    const [gx, gy] = stuck.current;
    put(d.i, () => moveBy({ ...to, x: gx ?? to.x, y: gy ?? to.y }, 0, 0), d.mark);
  };
  const onStageUp = () => {
    stageDrag.current = null;
    stuck.current = [null, null];
  };

  const place = (k: number) => {
    if (!item) return;
    const f = frameNow();
    const r = stage.current?.soloLayer?.rect(sel);
    const size = r && r.width > 0 ? { w: r.width / f.w, h: r.height / f.h } : roughSize(item);
    put(sel, (o) => moveBy({ ...o, ...spot(k % 3, Math.floor(k / 3), size.w, size.h) }, 0, 0));
  };

  // ----------------------------------------------------- the time line --

  // (By the ruler: the lanes under it are as wide.)
  const timeAt = (x: number) => {
    const r = ruler.current!.getBoundingClientRect();
    return win.start + ((x - r.left) / r.width) * win.len;
  };

  const drawBeats = (ctx: CanvasRenderingContext2D, xAt: (t: number) => number, w: number, top: number, h: number) => {
    const { info, win } = view.current;
    const b = beatLen(info?.grid ?? null);
    if (!info?.grid || !b) return;
    const px = (w / win.len) * b;
    // Beats while there is room for them, then bars alone, then nothing.
    const by = px > 5 ? 1 : px * 4 > 5 ? 4 : 0;
    if (!by) return;
    for (let n = Math.ceil((win.start - info.grid[1]) / b / by) * by; ; n += by) {
      const t = info.grid[1] + n * b;
      if (t > win.start + win.len) return;
      ctx.fillStyle = n % 4 === 0 ? pal.inkA[by === 1 ? 22 : 10] : pal.inkA[7];
      ctx.fillRect(Math.round(xAt(t)), top, 1, h);
    }
  };
  const drawCursor = (ctx: CanvasRenderingContext2D, xAt: (t: number) => number, h: number) => {
    ctx.fillStyle = pal.ink;
    ctx.fillRect(Math.round(xAt(clock.read().at)) - 1, 0, 2, h);
  };

  const ruler = useCanvas((ctx, w, h) => {
    const { info, win } = view.current;
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    if (!info || info.duration <= 0) return;
    const xAt = (t: number) => ((t - win.start) / win.len) * w;
    const mid = (h + RULER) / 2;
    const wf = wave.current;
    if (wf && info.waveformRate) {
      const rate = info.waveformRate;
      drawBands(ctx, wf, 0, w, 1, (x) => (win.start + (x / w) * win.len) * rate, mid, (h - RULER) / 2 - 2, 0.9);
    } else {
      ctx.fillStyle = pal.waveLine;
      ctx.fillRect(0, mid, w, 1);
    }
    drawBeats(ctx, xAt, w, RULER, h - RULER);
    const step = tickStep(w / win.len);
    ctx.font = "10px var(--font-num), monospace";
    for (let n = Math.ceil(win.start / step); n * step <= win.start + win.len; n++) {
      const x = Math.round(xAt(n * step));
      ctx.fillStyle = pal.inkA[40];
      ctx.fillRect(x, 0, 1, 5);
      ctx.fillStyle = pal.inkA[70];
      ctx.fillText(formatTime(n * step + 1e-6, step < 1), x + 4, 10);
    }
    drawCursor(ctx, xAt, h);
  });

  const bars = useCanvas((ctx, w, h) => {
    const { list, sel, lane, win, files, ready } = view.current;
    ctx.fillStyle = pal.waveBg;
    ctx.fillRect(0, 0, w, h);
    if (!ready) return;
    const xAt = (t: number) => ((t - win.start) / win.len) * w;
    drawBeats(ctx, xAt, w, 0, h);
    ctx.font = "11px system-ui, sans-serif";
    list.forEach((o, i) => {
      const a = xAt(o.start);
      const b = Math.max(a + 3, xAt(o.end));
      if (b < 0 || a > w) return;
      const y = lane[i] * LANE + 1;
      const lost = o.kind !== "text" && typeof files[o.path] === "string";
      const color = lost ? pal.red : o.kind === "text" ? pal.mix : o.kind === "image" ? pal.green : pal.partBreak;
      ctx.save();
      ctx.beginPath();
      ctx.rect(a, y, b - a, LANE - 2);
      ctx.clip();
      ctx.globalAlpha = i === sel ? 0.5 : 0.28;
      ctx.fillStyle = color;
      ctx.fillRect(a, y, b - a, LANE - 2);
      ctx.globalAlpha = 1;
      if (lost) {
        // Hatched: there is nothing to show.
        ctx.strokeStyle = color;
        ctx.lineWidth = 1;
        ctx.beginPath();
        for (let x = Math.max(a, -LANE) - LANE - (Math.max(a, -LANE) % 7); x < Math.min(b, w); x += 7) {
          ctx.moveTo(x, y + LANE);
          ctx.lineTo(x + LANE, y);
        }
        ctx.stroke();
      }
      ctx.fillStyle = color;
      ctx.fillRect(a, y, 2, LANE - 2);
      ctx.fillRect(b - 2, y, 2, LANE - 2);
      ctx.fillStyle = pal.ink;
      ctx.fillText(titleOf(o), Math.max(a, 0) + 6, y + 13);
      if (i === sel) {
        ctx.strokeStyle = pal.ink;
        ctx.lineWidth = 1.5;
        ctx.strokeRect(a + 0.75, y + 0.75, b - a - 1.5, LANE - 3.5);
      }
      ctx.restore();
    });
    drawCursor(ctx, xAt, h);
  });

  /** The bar under the pointer, and what of it. */
  const barAt = (e: React.PointerEvent<HTMLElement>): { i: number; part: "move" | "start" | "end" } | null => {
    const r = e.currentTarget.getBoundingClientRect();
    const [x, row] = [e.clientX - r.left, Math.floor((e.clientY - r.top) / LANE)];
    const xAt = (t: number) => ((t - win.start) / win.len) * r.width;
    let near: { i: number; part: "move" | "start" | "end" } | null = null;
    for (let i = list.length - 1; i >= 0; i--) {
      if (lane[i] !== row) continue;
      const [a, b] = [xAt(list[i].start), Math.max(xAt(list[i].start) + 3, xAt(list[i].end))];
      const part = grabAt(a, b, x);
      if (part && x >= a && x <= b) return { i, part };
      if (part) near ??= { i, part };
    }
    return near;
  };
  const onBarDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (!ready || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const hit = barAt(e);
    if (!hit) {
      setDraft((d) => select(d, -1));
      return onLineDown(e);
    }
    const from = list[hit.i];
    setDraft((d) => select(d, hit.i));
    const off = timeAt(e.clientX) - (hit.part === "end" ? from.end : from.start);
    barDrag.current = { kind: "bar", ...hit, from, x: e.clientX, off, mark: `bar ${++marks}`, moved: false };
  };
  const onLineDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (!ready || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    barDrag.current = { kind: "cursor" };
    go(snapTo(timeAt(e.clientX)));
  };
  const onLineMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const d = barDrag.current;
    if (!d) return;
    const t = timeAt(e.clientX);
    if (d.kind === "cursor") return go(snapTo(t));
    if (!d.moved && Math.abs(e.clientX - d.x) < SLACK) return;
    d.moved = true;
    put(d.i, () => dragged(d.from, d.part, t - d.off, snapTo, dur), d.mark);
  };
  const onBarMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (barDrag.current) return onLineMove(e);
    const part = barAt(e)?.part;
    e.currentTarget.style.cursor = part === "move" ? "grab" : part ? "ew-resize" : "";
  };
  const onLineUp = () => {
    const d = barDrag.current;
    barDrag.current = null;
    if (d?.kind === "bar" && !d.moved) pick(d.i);
  };
  const lineHandlers = { onPointerUp: onLineUp, onPointerCancel: () => (barDrag.current = null) };

  const onWheel = (e: React.WheelEvent<HTMLElement>) => {
    if (dur <= 0) return;
    const el = e.currentTarget;
    const side = Math.abs(e.deltaX) > Math.abs(e.deltaY);
    if (side) return setWin((w) => spanAt(w.start + (e.deltaX / el.clientWidth) * w.len, w.len, clock.read().at, dur));
    // More lanes than fit: there the wheel goes through them.
    if (el === laneBox.current && el.scrollHeight > el.clientHeight && !e.ctrlKey && !e.metaKey) return;
    zoom(Math.exp(e.deltaY * 0.002), timeAt(e.clientX));
  };
  const zoom = (f: number, about = clock.read().at) => setWin((w) => zoomed(w, f, about, clock.read().at, dur));

  // The lane of the selected item comes into view.
  const selLane = item ? lane[sel] : -1;
  useEffect(() => {
    const el = laneBox.current;
    if (!el || selLane < 0) return;
    const y = selLane * LANE;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + LANE > el.scrollTop + el.clientHeight) el.scrollTop = y + LANE - el.clientHeight;
  }, [selLane]);

  // ------------------------------------------------------------ fields --

  const patch = (p: Partial<Overlay>, mark: string | null = null) => put(sel, (o) => ({ ...o, ...p }) as Overlay, mark);
  /** Times typed, or taken from the cursor. */
  const setStart = (t: number) => {
    if (!item) return;
    const to = startAt(item, t, dur);
    setError(null);
    put(sel, () => to);
    setWin((w) => withItem(w, to, clock.read().at, dur));
  };
  const setEnd = (t: number) => {
    if (!item) return;
    const to = endAt(item, t, dur);
    setError(to ? null : `Конец должен быть позже начала (${formatPoint(item.start)})`);
    if (to) put(sel, () => to);
  };
  const known = item && item.kind !== "text" ? files[item.path] : undefined;
  const loaders = shownDecks(fourDecks);
  const deckName = run.deck >= 0 ? DECK_NAMES[run.deck] : "";
  const most = item?.kind === "text" ? 50 : 150;
  const told = opening > 0 ? "Открываю файл…" : hidden && "Вставки сейчас скрыты: в панели «Видео» снята галочка «Надписи и вставки»";

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && void leave()}>
      <div
        className="modal wide ve-window"
        ref={box}
        tabIndex={-1}
        onPointerDownCapture={(e) => {
          // What was typed counts before a press selects another item: its field goes.
          const field = document.activeElement as HTMLElement | null;
          if (field?.matches("textarea, input.text-input") && field !== e.target) field.blur();
        }}
      >
        <header>
          <h2>Видеоредактор</h2>
          <span className="ve-track" title={path}>
            {track ? `${track.artist ? `${track.artist} — ` : ""}${track.title}` : fileName(path)}
          </span>
          <button className="icon-btn" onClick={() => void leave()} title="Закрыть">
            ×
          </button>
        </header>

        <div className="ve-bar">
          <button className="small" onClick={addText} disabled={!ready} title="Надпись там, где курсор">
            + Текст
          </button>
          <button className="small" onClick={() => void addChosen("image")} disabled={!ready} title="PNG, JPG, GIF, WebP, BMP. Файл можно и перетащить в окно">
            + Картинка…
          </button>
          <button className="small" onClick={() => void addChosen("video")} disabled={!ready} title="MP4, M4V, MOV. Файл можно и перетащить в окно">
            + Видео…
          </button>
          <i />
          <button className="small" onClick={copy} disabled={!item} title={`Такая же вставка от курсора (${MOD}D)`}>
            Копия
          </button>
          <button className="small" onClick={remove} disabled={!item} title="Удалить выбранную вставку (Delete)">
            Удалить
          </button>
          <i />
          <button className="small" onClick={() => setDraft(undo)} disabled={!draft.past.length} title={`Отменить последнее изменение (${MOD}Z)`} aria-label="Отменить изменение">
            <Turn />
          </button>
          <button className="small" onClick={() => setDraft(redo)} disabled={!draft.next.length} title={`Вернуть отменённое (${IS_MAC ? "⇧⌘Z" : "Ctrl+Y"})`} aria-label="Вернуть изменение">
            <Turn back />
          </button>
        </div>

        <div className="ve-main">
          <div className="ve-screen">
            <div className="video-stage">
              <canvas ref={picture} />
              <div ref={layer} className="video-overlay" />
            </div>
            {/* In the colours of «Ночь», as the picture under it is in every theme. */}
            <div className="ve-hands" data-theme="night" ref={hands} onPointerDown={onStageDown} onPointerMove={onStageMove} onPointerUp={onStageUp} onPointerCancel={onStageUp} onDoubleClick={() => item?.kind === "text" && words.current?.select()}>
              <i className="ve-guide across" ref={(el) => void (guides.current[0] = el)} hidden />
              <i className="ve-guide down" ref={(el) => void (guides.current[1] = el)} hidden />
              <div className="ve-frame" ref={frame} hidden>
                {CORNERS.map(([x, y], k) => (
                  <b key={k} data-corner style={{ left: `${x * 100}%`, top: `${y * 100}%`, cursor: x === y ? "nwse-resize" : "nesw-resize" }} />
                ))}
              </div>
            </div>
          </div>

          <div className="ve-side">
            {item ? (
              <div className="ve-props" key={sel}>
                <div className="ve-head">
                  <button className="small" onClick={() => setDraft((d) => select(d, -1))} title="Все вставки" aria-label="Все вставки">
                    ‹
                  </button>
                  <b>{NAMES[item.kind]}</b>
                  <span>
                    {sel + 1} из {list.length}
                  </span>
                  <button className="small" onClick={() => raise(1)} disabled={sel === list.length - 1} title="Выше: поверх других вставок" aria-label="Выше других">
                    ↑
                  </button>
                  <button className="small" onClick={() => raise(-1)} disabled={sel === 0} title="Ниже: под другими вставками" aria-label="Ниже других">
                    ↓
                  </button>
                </div>
                {item.kind === "text" ? (
                  <>
                    <textarea
                      ref={words}
                      className="ve-words"
                      rows={2}
                      maxLength={MAX_TEXT}
                      value={item.text}
                      aria-label="Текст надписи"
                      placeholder="Текст; можно в несколько строк"
                      onChange={(e) => patch({ text: e.target.value }, "words")}
                      onBlur={settle}
                    />
                    <div className="ve-field">
                      <span>Шрифт</span>
                      <Choice label="Шрифт" value={item.font} all={FONTS} onChange={(font) => patch({ font })} />
                    </div>
                    <div className="ve-field">
                      <span>Цвет</span>
                      <input type="color" aria-label="Цвет" value={item.color} onChange={(e) => patch({ color: e.target.value }, "color")} onBlur={settle} />
                      <label className="check">
                        <input type="checkbox" checked={item.outline != null} onChange={(e) => patch({ outline: e.target.checked ? OUTLINE : null })} />
                        Обводка
                      </label>
                      {item.outline != null && <input type="color" aria-label="Цвет обводки" value={item.outline} onChange={(e) => patch({ outline: e.target.value }, "outline")} onBlur={settle} />}
                    </div>
                  </>
                ) : (
                  <>
                    <div className="ve-file">
                      <span title={item.path}>{fileName(item.path)}</span>
                      <button className="small" onClick={() => void replace(item)}>
                        {known === "missing" ? "Найти…" : "Заменить…"}
                      </button>
                    </div>
                    {typeof known === "string" && <p className="ve-lost">{known === "missing" ? `Файла нет: ${fileName(item.path)}` : badFile(item.kind)}</p>}
                    {crowd[sel] != null && (
                      <p className="ve-lost" title="Поднимите его выше (↑) или разведите клипы по времени">
                        {`Видно не больше ${CLIPS} клипов сразу: с ${formatTime(crowd[sel], true)} этот скрыт, выше него уже ${CLIPS}`}
                      </p>
                    )}
                  </>
                )}
                <div className="ve-field">
                  <span>Начало</span>
                  <Moment label="Начало" value={item.start} max={dur} onChange={setStart} />
                  <button className="small" onClick={() => setStart(clock.read().at)} title="Начало — там, где курсор">
                    Курсор
                  </button>
                </div>
                <div className="ve-field">
                  <span>Конец</span>
                  <Moment label="Конец" value={item.end} min={item.start + MIN_LEN} max={dur} onChange={setEnd} />
                  <button className="small" onClick={() => setEnd(clock.read().at)} title="Конец — там, где курсор">
                    Курсор
                  </button>
                </div>
                <div className="ve-field">
                  <span>Появление</span>
                  <NumberField value={round(item.fadeIn, 100)} min={0} max={30} step={0.1} onChange={(fadeIn) => patch({ fadeIn })} title="Секунды, 0–30; не дольше половины показа" />
                  <span className="ve-unit">с</span>
                  <span>Исчезание</span>
                  <NumberField value={round(item.fadeOut, 100)} min={0} max={30} step={0.1} onChange={(fadeOut) => patch({ fadeOut })} title="Секунды, 0–30; не дольше половины показа" />
                  <span className="ve-unit">с</span>
                </div>
                <div className="ve-field">
                  <span>Анимация</span>
                  <Choice label="Анимация" value={item.anim} all={item.kind === "text" ? ANIMS : ANIMS.slice(0, 4)} onChange={(anim) => patch({ anim })} />
                </div>
                <div className="ve-field">
                  <span>Размер</span>
                  <input
                    type="range"
                    aria-label="Размер"
                    min={SIZES[0] * 100}
                    max={most}
                    step={0.5}
                    value={Math.min(most, item.size * 100)}
                    onChange={(e) => put(sel, (o) => sized(o, Number(e.target.value) / 100), "size")}
                    onPointerUp={settle}
                    onKeyUp={settle}
                  />
                  <NumberField value={round(item.size * 100, 10)} min={SIZES[0] * 100} max={SIZES[1] * 100} step={0.1} onChange={(v) => put(sel, (o) => sized(o, v / 100))} title={item.kind === "text" ? "Высота букв от высоты кадра" : "Ширина от ширины кадра"} />
                  <span className="ve-unit">%</span>
                </div>
                <div className="ve-field">
                  <span>Место</span>
                  <div className="ve-spots">
                    {SPOTS.map((name, k) => (
                      <button key={k} onClick={() => place(k)} title={name} aria-label={name} />
                    ))}
                  </div>
                  <small title="Стрелки двигают понемногу, с Shift — дальше. Мышью вставка прилипает к середине и третям кадра, с Alt — нет">или мышью и стрелками</small>
                </div>
                {item.kind === "video" && (
                  <>
                    <div className="ve-field">
                      <span>С секунды</span>
                      <NumberField value={round(item.from, 100)} min={0} max={typeof known === "number" ? Math.max(0, Math.floor((known - 0.1) * 10) / 10) : 86400} step={0.1} onChange={(from) => patch({ from })} title="С какого места клипа начать" />
                      {typeof known === "number" && <small>из {known.toFixed(1)}</small>}
                    </div>
                    <div className="ve-field">
                      <span>Если клип короче</span>
                      <Choice label="Если клип короче" value={item.fill} all={FILLS} onChange={(fill) => patch({ fill })} />
                    </div>
                    <small>Без звука: звучит только трек</small>
                  </>
                )}
              </div>
            ) : list.length ? (
              <div className="ve-list">
                {list.map((o, i) => (
                  <button key={i} onClick={() => pick(i)}>
                    <span>{formatTime(o.start, true)}</span>
                    <b>{titleOf(o)}</b>
                    <em className={crowd[i] != null || (o.kind !== "text" && typeof files[o.path] === "string") ? "lost" : ""}>
                      {o.kind !== "text" && files[o.path] === "missing" ? "Файла нет" : o.kind !== "text" && files[o.path] === "bad" ? "Не открывается" : crowd[i] != null ? "Виден не всегда" : NAMES[o.kind]}
                    </em>
                  </button>
                ))}
              </div>
            ) : (
              ready && (
                <p className="ve-empty">
                  Надписи, картинки и клипы поверх изображения трека. Поставьте курсор на нужное место и нажмите «+ Текст», «+ Картинка…» или «+ Видео…». Файлы можно перетащить прямо
                  на картинку или на шкалу времени.
                </p>
              )
            )}
          </div>
        </div>

        <div className="ve-transport">
          <button className="small ve-play" onClick={play} disabled={!ready} title={run.mode === "hall" ? "Только картинка в этом окне: деку редактор не трогает (пробел)" : "Пробел"}>
            {run.playing ? "❚❚ Пауза" : "▶ Играть"}
          </button>
          <Clock clock={clock} duration={dur} />
          {run.mode === "own" ? (
            <>
              <span className="ve-note">Чтобы слышать трек, загрузите его на деку:</span>
              {loaders.map((i) => (
                <button key={i} className="small" onClick={() => useStore.getState().loadTrack(i, path)} title={`Загрузить на деку ${DECK_NAMES[i]}`}>
                  {DECK_NAMES[i]}
                </button>
              ))}
            </>
          ) : (
            <>
              <span className="ve-note">
                {run.mode === "deck" ? `Дека ${deckName}` : run.mode === "ours" ? `Дека ${deckName} играет в зал — отсюда её можно только остановить` : run.follows ? `Дека ${deckName} выведена в зал — редактор её не трогает` : `Дека ${deckName} выведена в зал — курсор двигается только здесь, без звука`}
              </span>
              {!run.follows && (
                <button
                  className="small"
                  onClick={() => {
                    clock.follow();
                    refresh();
                    toCursor();
                  }}
                  title={`Курсор снова идёт за декой ${deckName}`}
                >
                  За декой
                </button>
              )}
            </>
          )}
          <span className="spacer" />
          <label className="check" title={grid ? "Курсор и края вставок встают на доли" : "У трека нет сетки: курсор и края вставок встают на десятые доли секунды"}>
            <input type="checkbox" checked={snap} onChange={(e) => setSnap(e.target.checked)} />
            {grid ? "К долям" : "К 0,1 с"}
          </label>
          <button className="small" onClick={() => zoom(1.5)} title="Показать больше времени (колесо мыши)" aria-label="Показать больше времени">
            −
          </button>
          <button className="small" onClick={() => zoom(1 / 1.5)} title="Крупнее (колесо мыши)" aria-label="Крупнее">
            +
          </button>
        </div>

        <div className="ve-time">
          <canvas ref={ruler} className="ve-ruler" aria-label="Волна трека: щелчок ставит курсор" onPointerDown={onLineDown} onPointerMove={onLineMove} onWheel={onWheel} {...lineHandlers} />
          <div className="ve-lanes" ref={laneBox} onWheel={onWheel}>
            <canvas ref={bars} style={{ height: rows * LANE }} aria-label="Вставки на шкале времени: тянутся сами и за края" onPointerDown={onBarDown} onPointerMove={onBarMove} {...lineHandlers} />
          </div>
        </div>

        <footer>
          {error ? <p className="error hint">{error}</p> : told && <p className="hint ve-note">{told}</p>}
          <button className="small" onClick={() => void leave()} disabled={busy}>
            {unsaved ? "Отмена" : "Закрыть"}
          </button>
          <button className="small primary" onClick={() => void save()} disabled={busy || opening > 0 || !changed} title={opening > 0 ? "Файл ещё открывается" : undefined}>
            {busy ? "Сохраняю…" : "Сохранить"}
          </button>
        </footer>
      </div>
    </div>
  );
}

const round = (v: number, by: number) => Math.round(v * by) / by;

/** What to call an item: its words, or its file. */
function titleOf(o: Overlay): string {
  return o.kind === "text" ? o.text.trim().replace(/\s*\n\s*/g, " / ") || "Пустая надпись" : fileName(o.path);
}

function Choice<T extends string>({ label, value, all, onChange }: { label: string; value: T; all: [T, string][]; onChange: (v: T) => void }) {
  return (
    <select aria-label={label} value={value} onChange={(e) => onChange(e.target.value as T)}>
      {all.map(([v, name]) => (
        <option key={v} value={v}>
          {name}
        </option>
      ))}
    </select>
  );
}

/** The arrow of undo; `back`: of redo. */
const Turn = ({ back }: { back?: boolean }) => (
  <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden style={back ? { transform: "scaleX(-1)" } : undefined}>
    <path d="M6 2.5 2.5 6 6 9.5M3 6h6.5a3.75 3.75 0 0 1 0 7.5H6" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

/** Where the cursor is. By itself: the rest of the window need not be drawn
 * anew ten times a second. */
function Clock({ clock, duration }: { clock: EditorClock; duration: number }) {
  const el = useRef<HTMLSpanElement>(null);
  useAnimationFrame(() => {
    const text = `${formatTime(clock.read().at, true)} / ${formatTime(duration)}`;
    if (el.current && el.current.textContent !== text) el.current.textContent = text;
  });
  return <span className="ve-clock" ref={el} />;
}

/** A time that counts once it is typed whole, and reads as one. (One before
 * `min` is given out as well: the editor says why it will not do.) */
function Moment({ value, min = 0, max, label, onChange }: { value: number; min?: number; max: number; label: string; onChange: (t: number) => void }) {
  const [text, setText] = useState<string | null>(null);
  const read = text == null ? value : parseTime(text);
  const none = read == null || (max > 0 && read > max);
  const bad = none || (text != null && read < min - 1e-6);
  const done = () => {
    if (text != null && !none) onChange(read);
    setText(null);
  };
  return (
    <input
      className={`text-input ve-moment ${bad ? "bad" : ""}`}
      aria-label={label}
      title="Минуты и секунды: 1:23.5"
      value={text ?? formatPoint(value)}
      onChange={(e) => setText(e.target.value)}
      onBlur={done}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.blur();
        if (e.key === "Escape" && text != null) {
          e.stopPropagation();
          setText(null);
        }
      }}
    />
  );
}
