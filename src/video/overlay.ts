// Texts, pictures and clips put over a track's picture: when each is on the
// screen, how it comes in, where a clip has got to, and the bars on the
// editor's time line. Everything is worked out from the place in the track,
// so tempo, loops, reverse and scratching need nothing of their own. No DOM
// and no Tauri here: tested with node.
import type { ClipOverlay, ImageOverlay, Overlay, OverlayFill, TextOverlay } from "../lib/types.ts";

export type { ClipOverlay, ImageOverlay, Overlay, TextOverlay };

/** An overlay as it is at one moment. */
export interface Look {
  /** 0…1. */
  opacity: number;
  /** How far from its place, in widths and heights of the frame. */
  dx: number;
  dy: number;
  scale: number;
  /** How many of the text's letters are there (0 for a picture or a clip). */
  chars: number;
}

/** The shortest overlay, seconds (as the app checks). */
export const MIN_LEN = 0.1;
/** An overlay comes in over this long at most, seconds. */
const ENTER = 0.5;
/** Typing: seconds a letter. */
const LETTER = 0.06;
/** A clip stops this long before its end: there is no picture at the end itself. */
const LAST = 0.04;
/** How fast a clip may play to fill its place. */
const RATES = [0.25, 4];
/** A clip is opened this long before it is shown, and kept as long after. */
const AHEAD = 5;
/** Clips one track may have open at once: each is one more decoder of the
 * system's. */
export const CLIPS = 3;
/** Less of a side than this is not seen. */
const FAINT = 0.01;

const clamp = (v: number, from: number, to: number) => Math.max(from, Math.min(to, v));

let segmenter: Intl.Segmenter | null = null;
/** The last texts taken apart: asked about in every frame. */
const taken = new Map<string, string[]>();

/** A text's letters as they are seen: an emoji of several signs is one. */
export function letters(text: string): string[] {
  const known = taken.get(text);
  if (known) return known;
  segmenter ??= new Intl.Segmenter(undefined, { granularity: "grapheme" });
  const cut = Array.from(segmenter.segment(text), (s) => s.segment);
  if (taken.size >= 100) taken.clear();
  taken.set(text, cut);
  return cut;
}

/** How it looks at `t` seconds of the track; null: it is not on the screen. */
export function look(o: Overlay, t: number): Look | null {
  if (!(t >= o.start && t < o.end)) return null;
  const len = o.end - o.start;
  const since = t - o.start;
  const fi = Math.min(o.fadeIn, len / 2);
  const fo = Math.min(o.fadeOut, len / 2);
  const opacity = clamp(Math.min(fi > 0 ? since / fi : 1, fo > 0 ? (o.end - t) / fo : 1), 0, 1);
  const e = 1 - (1 - clamp(since / Math.min(ENTER, len / 2), 0, 1)) ** 3;
  const n = o.kind === "text" ? letters(o.text).length : 0;
  const typed = o.anim === "type" && n > 0 ? clamp(since / Math.min(len / 2, n * LETTER), 0, 1) : 1;
  return {
    opacity,
    dx: o.anim === "slide" ? (e - 1) * 0.25 : 0,
    dy: o.anim === "rise" ? (1 - e) * 0.08 : 0,
    scale: o.anim === "zoom" ? 0.6 + 0.4 * e : 1,
    chars: Math.ceil(n * typed),
  };
}

/** Whether a clip with `rest` seconds left can be stretched over `len`. */
export function stretches(rest: number, len: number): boolean {
  return rest > 0 && rest / len >= RATES[0] && rest / len <= RATES[1];
}

/** Where a clip of `clip` seconds is at `t` of the track, how fast it goes
 * there (at the track's own speed) and whether it moves at all. Before and
 * after its time it waits at its first and last picture. */
export function clipTime(o: Overlay, t: number, clip: number): { at: number; rate: number; running: boolean } {
  if (o.kind !== "video" || !(clip > 0) || !Number.isFinite(clip)) return { at: 0, rate: 1, running: false };
  const last = Math.max(0, clip - LAST);
  const from = clamp(o.from, 0, last);
  const len = o.end - o.start;
  const u = clamp(t - o.start, 0, len);
  const inside = t >= o.start && t < o.end;
  const rest = clip - from;
  let fill: OverlayFill = o.fill;
  if (fill === "stretch" && !stretches(rest, len)) fill = "hold";
  // (Begun at its very end, there is nothing to go round.)
  if (fill === "loop" && rest <= 2 * LAST) fill = "hold";
  if (fill === "loop") return { at: from + (u % rest), rate: 1, running: inside };
  if (fill === "stretch") return { at: Math.min(last, from + (u * rest) / len), rate: rest / len, running: inside };
  return { at: Math.min(last, from + u), rate: 1, running: inside && u < rest };
}

/** Which clips are to be open now, by index: those on the screen first (the
 * higher ones, when there are too many), then those about to come, the
 * nearest first. One that is open already stays a while after its time: the
 * track may go back to it. A bad one does not open and takes nobody's place. */
export function clipsWanted(list: Overlay[], t: number, reverse: boolean, state: (i: number) => "open" | "shut" | "bad", most = CLIPS): number[] {
  const near: { i: number; off: number }[] = [];
  list.forEach((o, i) => {
    const now = o.kind === "video" ? state(i) : "bad";
    if (now === "bad") return;
    const before = o.start - t;
    const after = t - o.end;
    if (before <= 0 && after < 0) near.push({ i, off: 0 });
    // (A little further for an open one: scratching about the edge must not
    // open and close it over and over.)
    else if (before > 0 && before <= AHEAD + (now === "open" ? 1 : 0)) near.push({ i, off: before });
    else if (after >= 0 && after < AHEAD && (now === "open" || reverse)) near.push({ i, off: after });
  });
  near.sort((a, b) => a.off - b.off || b.i - a.i);
  return near.slice(0, Math.max(0, most)).map((n) => n.i);
}

/** How many clips a side may have open, of which `gain` is seen and beside
 * which `open` are open on the other. Both sides of a mix keep theirs until it
 * is over, or clips would go out half way. A side not seen yet only gets ready,
 * with what the other leaves. */
export const clipsFor = (gain: number, open: number) => (gain > FAINT ? CLIPS : Math.max(0, CLIPS - open));

/** From when a clip is not seen, because as many as may be open are over it
 * (see `clipsWanted`); null: it is seen all its time. `opens`: a file that does
 * not open takes nobody's place. */
export function crowdedAt(list: Overlay[], i: number, opens: (o: ClipOverlay) => boolean = () => true): number | null {
  const o = list[i];
  if (o?.kind !== "video" || !opens(o)) return null;
  const over = list.slice(i + 1).filter((a): a is ClipOverlay => a.kind === "video" && opens(a) && a.start < o.end && a.end > o.start);
  // (There can be more of them only where one begins.)
  const from = [o.start, ...over.map((a) => Math.max(o.start, a.start))].sort((a, b) => a - b);
  return from.find((t) => over.filter((a) => a.start <= t && a.end > t).length >= CLIPS) ?? null;
}

/** Whose overlays are drawn, and how much of each is seen (0…1): those of the
 * decks on the two sides, as the picture goes across. The side seen more comes
 * first: the other gets ready with what it leaves (`clipsFor`). `same`: the
 * deck, its picture and its overlays are of one track; the program tells of
 * them one after another. */
export function overlaid([l, r]: [number, number], mix: number, same: (deck: number) => boolean): { deck: number; gain: number }[] {
  const left = { deck: l, gain: 1 - mix };
  const right = { deck: r, gain: mix };
  return (mix < 0.5 ? [left, right] : [right, left]).filter((s) => same(s.deck));
}

/** The frame the overlays are placed in: 16:9, whole and centred on a screen
 * of `w` × `h`. */
export function frameBox(w: number, h: number): { x: number; y: number; w: number; h: number } {
  if (!(w > 0) || !(h > 0)) return { x: 0, y: 0, w: 0, h: 0 };
  const k = Math.min(w / 16, h / 9);
  return { x: (w - 16 * k) / 2, y: (h - 9 * k) / 2, w: 16 * k, h: 9 * k };
}

/** The lane of each bar on the time line: the first one free where it begins. */
export function lanes(list: Overlay[]): number[] {
  const free: number[] = [];
  const out = list.map(() => 0);
  const order = list.map((_, i) => i).sort((a, b) => list[a].start - list[b].start || a - b);
  for (const i of order) {
    // (One that ends where the next begins leaves its lane to it.)
    const lane = free.findIndex((end) => end <= list[i].start + 1e-6);
    out[i] = lane < 0 ? free.length : lane;
    free[out[i]] = list[i].end;
  }
  return out;
}

/** A bar dragged on the time line: `t` is where the pointer takes its edge
 * (`move`: its start). It cannot be turned inside out or leave the track. */
export function dragged(o: Overlay, part: "move" | "start" | "end", t: number, snap: (t: number) => number, duration: number): Overlay {
  if (part === "start") return { ...o, start: clamp(snap(t), 0, Math.max(0, o.end - MIN_LEN)) };
  if (part === "end") return { ...o, end: Math.max(o.start + MIN_LEN, Math.min(duration, snap(t))) };
  const len = Math.min(o.end - o.start, duration);
  const start = clamp(snap(t), 0, duration - len);
  return { ...o, start, end: start + len };
}
