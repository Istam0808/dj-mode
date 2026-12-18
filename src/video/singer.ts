// The singer's screen: which deck it follows and which part of the lyrics
// it shows. Pure functions, tested with `npm test`.
import type { DeckMedia, DeckSnapshot, KaraokeState } from "../lib/types.ts";
import { lineAt, sungPart, type LrcLine } from "./lrc.ts";

/** A line comes up this much before it is sung (seconds). */
export const AHEAD = 0.15;
/** A pause this long gets its own count (seconds). */
export const LONG_PAUSE = 6;
/** The last seconds of a pause count down: 3, 2, 1. */
export const COUNT = 3;

/**
 * The deck whose lyrics the singer reads: the karaoke singer's, else the
 * loudest playing deck that has lyrics or CD+G; none between songs.
 */
export function singerDeck(decks: DeckSnapshot[], media: (DeckMedia | null)[], karaoke: KaraokeState | null): number | null {
  const now = karaoke?.now;
  if (now && now.deck != null && media[now.deck]) return now.deck;
  let best: number | null = null;
  let loudest = 0.05;
  for (let i = 0; i < decks.length; i++) {
    const d = decks[i];
    const m = media[i];
    if (!d?.loaded || !d.playing || !m || !(m.lyrics || m.cdg)) continue;
    if (d.outGain > loudest) {
      loudest = d.outGain;
      best = i;
    }
  }
  return best;
}

/**
 * When a line is sung out: when the next one begins, or sooner when a long
 * pause follows it (by its word times, else by its length).
 */
export function lineDone(line: LrcLine): number {
  if (!line.text) return line.t;
  const words = line.words;
  const sung = words ? words[words.length - 1].t - line.t + 1.5 : 2 + line.text.length * 0.15;
  return line.t + Math.min(line.end - line.t, Math.max(3, sung));
}

export interface LyricView {
  /** The line being sung (its index), or -1. */
  cur: number;
  /** How much of it is sung, 0…1. */
  part: number;
  /** The line sung before, or -1. */
  prev: number;
  /** The lines to come, with text, at most `ahead` of them. */
  next: number[];
  /** In a long pause: seconds left until the next line, and how long the pause is. */
  wait: number | null;
  pause: number;
  /** The pause is the song's start. */
  intro: boolean;
}

/** What the singer sees at `time` (seconds into the song). */
export function lyricView(lines: LrcLine[], time: number, ahead = 3): LyricView {
  const k = lineAt(lines, time + AHEAD);
  const cur = k >= 0 && lines[k].text && time < lineDone(lines[k]) ? k : -1;
  let prev = cur >= 0 ? cur - 1 : k;
  while (prev >= 0 && !lines[prev].text) prev--;
  const next: number[] = [];
  for (let i = k + 1; i < lines.length && next.length < ahead; i++) if (lines[i].text) next.push(i);
  let wait: number | null = null;
  let pause = 0;
  if (cur < 0 && next.length) {
    const from = prev >= 0 ? lineDone(lines[prev]) : 0;
    const at = lines[next[0]].t;
    if (at - from >= LONG_PAUSE) {
      wait = Math.max(0, at - time);
      pause = at - from;
    }
  }
  const part = cur >= 0 ? sungPart({ ...lines[cur], end: lineDone(lines[cur]) }, time) : 0;
  return { cur, part, prev, next, wait, pause, intro: prev < 0 };
}

/** "2:31" */
export function clock(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
