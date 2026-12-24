// Beats, bars and phrases of the decks against each other, and what the
// waves have in common: one axis of heard time, one zoom. Pure, so it is
// tested without the app.
import { plural } from "./format.ts";
import { beatAt, BEATS_PER_BAR, timeOf, type Grid, type Pin } from "./grid.ts";
import { leadDeck } from "./suggest.ts";

/** A full phrase: 8 bars. */
export const PHRASE_BEATS = 32;

/** `x` taken into [0, m). */
const wrap = (x: number, m: number) => ((x % m) + m) % m;

/** The grid the waves are drawn by: the snapshot has the one where the
 * playhead is; a floating grid goes from its anchors, so lines further off
 * are right too. */
export function waveGrid(
  info: { bpm: number | null; firstBeat: number; anchors: Pin[] },
  snap: { bpm: number | null; firstBeat: number },
): Grid | null {
  if (info.bpm != null && info.anchors.length >= 2) return { bpm: info.bpm, firstBeat: info.firstBeat, anchors: info.anchors };
  return snap.bpm ? { bpm: snap.bpm, firstBeat: snap.firstBeat } : null;
}

/** The time axis of a wave `w` px wide around the playhead. `zoom` is in
 * seconds as heard, so decks with their tempos matched line up. */
export function waveAxis(pos: number, tempo: number, w: number, zoom: number) {
  const center = Math.round(w / 2);
  const pps = w / (zoom * (1 + tempo));
  return { center, pps, tAt: (x: number) => pos + (x - center) / pps, xAt: (t: number) => center + (t - pos) * pps };
}

// --------------------------------------------------------------- phrases --

/** A beat where a full phrase starts. The first phrase may be a short one:
 * from the second on they are 32 beats apart. Phrases are seconds on the
 * same grid and start on beats. */
export function phraseOrigin(g: Grid, phrases: number[] | null): number {
  const at = phrases?.[1] ?? phrases?.[0];
  return at == null ? 0 : Math.round(beatAt(g, at));
}

/** Beats since the phrase began, 0 … 32. */
export function phraseBeat(beat: number, origin: number): number {
  return wrap(beat - origin, PHRASE_BEATS);
}

/** Own beats per beat of the leader once the tempos are matched: 1, 2 or ½,
 * whichever needs the smallest change (as the planner in Rust picks it). */
export function tempoRatio(leadBpm: number, bpm: number): 1 | 2 | 0.5 {
  const off = (m: number) => Math.abs(Math.log((leadBpm * m) / bpm));
  let best: 1 | 2 | 0.5 = 1;
  for (const m of [2, 0.5] as const) if (off(m) < off(best)) best = m;
  return best;
}

/** How many beats our phrase runs ahead of the leader's, the nearest way
 * round. `own` and `lead`: beats into the phrase, `m`: tempoRatio. At half
 * tempo two places in our phrase go with one of the leader's. */
export function phraseOffset(own: number, lead: number, m: number): number {
  const step = m === 0.5 ? PHRASE_BEATS / 2 : PHRASE_BEATS;
  return wrap(own - lead * m + step / 2, step) - step / 2;
}

/** Where a deck is in its phrase. */
export interface PhrasePlace {
  /** Beats into the phrase, 0 … 32. */
  at: number;
  /** The tempo heard. */
  bpm: number;
}

/** Beats now and then fall a hair short of a line: the playhead is worked
 * out between status updates. */
const SLACK = 0.03;

/** The bar of the phrase, 1 … 8. */
export const phraseBar = (p: PhrasePlace) => Math.floor(wrap(p.at + SLACK, PHRASE_BEATS) / BEATS_PER_BAR) + 1;

/** The beat of the bar, 0 … 3. */
export const barBeat = (p: PhrasePlace) => Math.floor(wrap(p.at + SLACK, BEATS_PER_BAR));

/** The phrases run together. */
export function samePhrase(own: PhrasePlace, lead: PhrasePlace): boolean {
  return Math.abs(phraseOffset(own.at, lead.at, tempoRatio(lead.bpm, own.bpm))) < 0.5;
}

/** What a click on a phrase did: «Дека B: +12 долей — фраза как на деке A». */
export function alignText(deck: string, beats: number, to: string): string {
  const n = Math.round(Math.abs(beats) * 10) / 10;
  if (!n) return "Фразы уже совпадают";
  const unit = Number.isInteger(n) ? plural(n, "доля", "доли", "долей") : "доли";
  return `Дека ${deck}: ${beats > 0 ? "+" : "−"}${String(n).replace(".", ",")} ${unit} — фраза как на деке ${to}`;
}

/** Calls `f` for every beat from `t0` to `t1`: 0 a beat, 1 a bar, 2 a phrase
 * (which opens a bar too). */
export function eachBeat(g: Grid, t0: number, t1: number, origin: number, f: (t: number, kind: 0 | 1 | 2) => void): void {
  const b0 = Math.ceil(beatAt(g, t0) - 1e-6);
  const b1 = Math.min(Math.floor(beatAt(g, t1) + 1e-6), b0 + 2000);
  for (let b = b0; b <= b1; b++) f(timeOf(g, b), wrap(b - origin, PHRASE_BEATS) === 0 ? 2 : wrap(b, BEATS_PER_BAR) === 0 ? 1 : 0);
}

// ------------------------------------------------------- the common wave --

/** The decks on the common wave: all that play (of those on screen), else
 * the lead deck standing still. `lead`: the loudest one playing, else
 * `fallback` (the one loaded last), else any that is loaded. */
export function drawnDecks(
  decks: { loaded: boolean; playing: boolean; outGain: number }[],
  shown: number[],
  fallback: number | null,
): { lead: number | null; decks: number[] } {
  const loaded = shown.filter((d) => decks[d]?.loaded);
  const lead = leadDeck(decks, shown, fallback) ?? loaded[0] ?? null;
  const playing = loaded.filter((d) => decks[d].playing);
  return { lead, decks: playing.length ? playing : lead == null ? [] : [lead] };
}

// -------------------------------------------------------- how it is shown --

/** Colours of the common wave: one per deck, by frequency, or by stems. */
export type RhythmMode = "decks" | "bands" | "stems";
export const RHYTHM_MODES: readonly RhythmMode[] = ["decks", "bands", "stems"];

export interface WaveView {
  /** The common wave is on. */
  rhythm: boolean;
  mode: RhythmMode;
  /** The words over the waves. */
  lyrics: boolean;
}

export const WAVE_KEYS = { rhythm: "djmode.wave.rhythm", mode: "djmode.wave.mode", lyrics: "djmode.wave.lyrics", zoom: "djmode.wave.zoom" } as const;

/** What this computer kept, or the defaults. `get`: localStorage's, which
 * may throw. */
export function readWaveView(get: (key: string) => string | null): WaveView {
  const read = (key: string) => {
    try {
      return get(key);
    } catch {
      return null;
    }
  };
  return {
    rhythm: read(WAVE_KEYS.rhythm) === "1",
    mode: RHYTHM_MODES.find((m) => m === read(WAVE_KEYS.mode)) ?? "decks",
    lyrics: read(WAVE_KEYS.lyrics) !== "0",
  };
}

/** Seconds across a wave, as heard. */
export const ZOOM_MIN = 2;
export const ZOOM_MAX = 32;
export const ZOOM_USUAL = 8;

/** A zoom within bounds; the usual one for anything that is no number. */
export function clampZoom(secs: number): number {
  return Number.isFinite(secs) && secs > 0 ? Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, secs)) : ZOOM_USUAL;
}

/** The slider goes by doublings: log2 of the seconds. */
export const zoomToSlider = (secs: number) => Math.log2(clampZoom(secs));
export const sliderToZoom = (v: number) => clampZoom(2 ** v);
