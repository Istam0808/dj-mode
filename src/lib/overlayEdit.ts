// The video editor's decisions that need no browser: the draft and its undo,
// new items, their places on the picture and on the time line.
// (When an overlay is on the screen and how it looks: video/overlay.ts.)
import { MIN_LEN } from "../video/overlay.ts";
import type { Overlay } from "./types.ts";

/** As the app checks. */
export const MOST = 64;
export const MAX_TEXT = 500;
export const SIZES = [0.02, 1.5] as const;
const PLACES = [-0.5, 1.5] as const;
export const PICTURE_FILES = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
export const CLIP_FILES = ["mp4", "m4v", "mov"];

/** The outline a text begins with. */
export const OUTLINE = "#000000";
/** How long a new text or picture stays, seconds. */
const NEW_SECS = 5;
const NEW_FADE = 0.4;

const clamp = (v: number, [from, to]: readonly [number, number]) => Math.max(from, Math.min(to, v));

export const fileName = (path: string) => path.split(/[\\/]/).pop() || path;

// ---------------------------------------------------------------- draft --

interface Step {
  list: Overlay[];
  /** The selected one, -1: none. */
  sel: number;
}

/** What is being edited, and what it was before each change. */
export interface Draft extends Step {
  past: Step[];
  next: Step[];
  /** The change going on: more of the same (a drag, typing) is one step. */
  mark: string | null;
}

const STEPS = 200;

export const draftOf = (list: Overlay[]): Draft => ({ list, sel: -1, past: [], next: [], mark: null });

export const sameList = (a: Overlay[], b: Overlay[]) => a === b || JSON.stringify(a) === JSON.stringify(b);

/** The list becomes `list`; `mark` names a change that goes on. */
export function change(d: Draft, list: Overlay[], sel = d.sel, mark: string | null = null): Draft {
  if (sameList(d.list, list)) return select(d, sel);
  const past = mark != null && mark === d.mark ? d.past : [...d.past, { list: d.list, sel: d.sel }].slice(-STEPS);
  return { list, sel, past, next: [], mark };
}

export const select = (d: Draft, sel: number): Draft => (sel === d.sel ? d : { ...d, sel, mark: null });

/** What was going on is over: the next change is a step of its own. */
export const rest = (d: Draft): Draft => (d.mark == null ? d : { ...d, mark: null });

export function undo(d: Draft): Draft {
  const was = d.past.at(-1);
  if (!was) return d;
  return { ...was, past: d.past.slice(0, -1), next: [{ list: d.list, sel: d.sel }, ...d.next], mark: null };
}

export function redo(d: Draft): Draft {
  const [to, ...next] = d.next;
  if (!to) return d;
  return { ...to, past: [...d.past, { list: d.list, sel: d.sel }], next, mark: null };
}

const ARROWS: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };

/** An arrow key moves the selected item (`far`: by more); null: `code` is not
 * one. While it is held that is one change, each press is a change of its own:
 * undo takes back the last one, not all the placing. */
export function nudge(d: Draft, code: string, far: boolean, held: boolean): Draft | null {
  const to = ARROWS[code];
  if (!to) return null;
  const by = far ? 0.05 : 0.005;
  return change(held ? d : rest(d), d.list.map((o, i) => (i === d.sel ? moveBy(o, to[0] * by, to[1] * by) : o)), d.sel, "keys");
}

/** The item `i` one higher (`by` 1) or lower on the screen. */
export function reorder(list: Overlay[], i: number, by: 1 | -1): Overlay[] {
  const to = i + by;
  if (!list[i] || !list[to]) return list;
  const out = [...list];
  [out[i], out[to]] = [out[to], out[i]];
  return out;
}

/** The first text without words, -1: none. The app does not keep one. */
export const blankText = (list: Overlay[]) => list.findIndex((o) => o.kind === "text" && !o.text.trim());

// ------------------------------------------------------------ new items --

/** `secs` from `at` on, or up to the end of the track; at the very end, the
 * last `secs` of it. */
export function room(at: number, secs: number, duration: number): { start: number; end: number } {
  let start = clamp(at, [0, duration]);
  if (duration - start < Math.min(0.5, secs)) start = Math.max(0, duration - secs);
  return { start, end: Math.min(duration, start + secs) };
}

/** An item with its start typed, or put where the cursor is. Not before its
 * end: then all of it goes there, as long as it was. */
export function startAt(o: Overlay, t: number, duration: number): Overlay {
  if (t <= o.end - MIN_LEN + 1e-6) return { ...o, start: Math.max(0, t) };
  return { ...o, ...room(t, o.end - o.start, duration) };
}

/** The same with its end; null: that is not after its start. */
export function endAt(o: Overlay, t: number, duration: number): Overlay | null {
  return t < o.start + MIN_LEN - 1e-6 ? null : { ...o, end: Math.min(duration, t) };
}

const fresh = (at: number, secs: number, duration: number) => ({ ...room(at, secs, duration), x: 0.5, y: 0.5, fadeIn: NEW_FADE, fadeOut: NEW_FADE, anim: "none" as const });

export function newText(at: number, duration: number): Overlay {
  return { kind: "text", ...fresh(at, NEW_SECS, duration), size: 0.09, text: "Текст", color: "#ffffff", outline: OUTLINE, font: "sans" };
}

export function newImage(path: string, at: number, duration: number): Overlay {
  return { kind: "image", ...fresh(at, NEW_SECS, duration), size: 0.4, path };
}

/** A clip takes the whole frame, for as long as it is itself. */
export function newClip(path: string, secs: number, at: number, duration: number): Overlay {
  return { kind: "video", ...fresh(at, secs, duration), size: 1, path, from: 0, fill: "loop" };
}

/** A copy: from the cursor on, or, with the cursor in the item itself, at the
 * same time a little aside. */
export function copyOf(o: Overlay, at: number, duration: number): Overlay {
  if (at >= o.start && at < o.end) return moveBy(o, 0.04, 0.04);
  return { ...o, ...room(at, o.end - o.start, duration) };
}

// ------------------------------------------------------- on the picture --

/** What the centre of an item keeps to: the middle and the thirds. */
const GUIDES = [1 / 3, 1 / 2, 2 / 3];

/** The guide `v` is nearer to than `near`, or none. */
export function guideAt(v: number, near: number): number | null {
  return GUIDES.find((g) => Math.abs(g - v) < near) ?? null;
}

export function moveBy(o: Overlay, dx: number, dy: number): Overlay {
  // (No tails of a sum in the file: a ten-thousandth is finer than a pixel.)
  const at = (v: number) => Math.round(clamp(v, PLACES) * 1e4) / 1e4;
  return { ...o, x: at(o.x + dx), y: at(o.y + dy) };
}

export const sized = (o: Overlay, size: number): Overlay => ({ ...o, size: Math.round(clamp(size, SIZES) * 1e4) / 1e4 });

/** Left between an item and the edge of the frame. */
const MARGIN = 0.04;

/** The middle of an item put to an edge, a corner or the centre: `col` and
 * `row` 0, 1, 2; `w`, `h`: its size by the frame's. One that does not fit
 * stands in the middle. */
export function spot(col: number, row: number, w: number, h: number): { x: number; y: number } {
  const along = (k: number, size: number) => {
    const least = MARGIN + size / 2;
    return k === 1 || least >= 0.5 ? 0.5 : k === 0 ? least : 1 - least;
  };
  return { x: along(col, w), y: along(row, h) };
}

/** Its size by the frame's when it is not on the screen to be measured. */
export function roughSize(o: Overlay): { w: number; h: number } {
  if (o.kind !== "text") return { w: o.size, h: o.size };
  const rows = o.text.split("\n");
  return { w: Math.min(1, (Math.max(...rows.map((r) => r.length)) * o.size * 0.55 * 9) / 16), h: rows.length * o.size * 1.2 };
}

interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** The item under the pointer, the highest one; -1: none. */
export function hitAt(rects: (Box | null)[], x: number, y: number): number {
  return rects.findLastIndex((r) => r && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
}

// --------------------------------------------------------- the time line --

/** The part of the track that is seen, seconds. */
export interface Span {
  start: number;
  len: number;
  /** Moved off the cursor by hand: it does not go with it until the cursor is
   * in it again, or no other place could be looked at while the track plays. */
  away: boolean;
}

const within = (s: { start: number; len: number }, t: number) => t >= s.start && t <= s.start + s.len;
const inTrack = (start: number, len: number, duration: number) => ({ start: clamp(start, [0, Math.max(0, duration - len)]), len });

/** Moved by hand to begin at `start`. */
export function spanAt(start: number, len: number, cursor: number, duration: number): Span {
  const s = inTrack(start, len, duration);
  return { ...s, away: !within(s, cursor) };
}

/** Closer (`by` under 1) or further; `about` stays where it is, or the middle
 * when that is not seen. */
export function zoomed(s: Span, by: number, about: number, cursor: number, duration: number): Span {
  const len = Math.max(Math.min(1, duration), Math.min(duration, s.len * by));
  const t = within(s, about) ? about : s.start + s.len / 2;
  return spanAt(t - ((t - s.start) / s.len) * len, len, cursor, duration);
}

/** The time line goes with the cursor: a page on when that runs out of it. */
export function withCursor(s: Span, cursor: number, duration: number): Span {
  if (within(s, cursor)) return s.away ? { ...s, away: false } : s;
  return s.away ? s : { ...inTrack(cursor - s.len * 0.1, s.len, duration), away: false };
}

/** An item is to be seen, if nothing of it is. */
export function withItem(s: Span, o: Overlay, cursor: number, duration: number): Span {
  return o.end < s.start || o.start > s.start + s.len ? spanAt(o.start - s.len * 0.3, s.len, cursor, duration) : s;
}

/** How near an edge of a bar (px) a press takes the edge, not the bar. */
const EDGE = 6;

/** What a press at `x` takes of a bar drawn from `a` to `b`; null: nothing.
 * A short bar has narrower edges, so that it can be moved, too. */
export function grabAt(a: number, b: number, x: number): "start" | "end" | "move" | null {
  if (x < a - EDGE || x > b + EDGE) return null;
  const edge = Math.min(EDGE, (b - a) / 4);
  return x < a + edge ? "start" : x > b - edge ? "end" : "move";
}

const TICKS = [0.1, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600];

/** Seconds between the marks of the ruler, `px` pixels a second. */
export const tickStep = (px: number) => TICKS.find((s) => s * px >= 56) ?? TICKS[TICKS.length - 1];

// ---------------------------------------------------------------- files --

type Take = (paths: string[], x: number, y: number) => void;
let take: Take | null = null;

/** The open editor takes the files dropped on the window. */
export function takeDrops(cb: Take): () => void {
  take = cb;
  return () => {
    if (take === cb) take = null;
  };
}

/** Files from Finder or Explorer dropped at a point of the window; false:
 * no editor is open to take them. */
export function dropOnEditor(paths: string[], x: number, y: number): boolean {
  take?.(paths, x, y);
  return take != null;
}
