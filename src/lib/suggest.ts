// Small pieces of the transition picks panel.
import type { KeyMatch } from "./types.ts";

/** What each key relation means, for a tooltip. */
export const KEY_MATCH: Record<KeyMatch, string> = {
  same: "Та же тональность",
  adjacent: "Соседняя на круге Камелота: переход незаметный",
  relative: "Параллельный мажор / минор: настроение меняется, гармония та же",
  boost: "+2 по кругу: заметный подъём",
  drop: "−2 по кругу: спад",
  diagonal: "Соседняя и другой лад: смелый, но гармоничный переход",
  semitone: "На полтона выше: классический подъём",
};

/** The tempo change as the DJ would read it: "+1.6%", "−0.8%", "0%". */
export function shiftLabel(shift: number | null): string {
  if (shift == null) return "";
  if (Math.abs(shift) < 0.05) return "0%";
  return `${shift > 0 ? "+" : "−"}${Math.abs(shift).toFixed(1)}%`;
}

/** How well it fits, for colour: 70 and up is good, 45 and up is fine. */
export function scoreGrade(score: number): "good" | "ok" | "poor" {
  return score >= 70 ? "good" : score >= 45 ? "ok" : "poor";
}

/** The tempo heard on a deck, to a tenth of a BPM (so a pitch fader at
 * rest does not ask for new picks every frame). */
export function heardBpm(bpm: number | null, tempo: number): number | null {
  return bpm ? Math.round(bpm * (1 + tempo) * 10) / 10 : null;
}

/** The deck the music comes from: the loudest one playing (of those on
 * screen), else the one loaded last. */
export function leadDeck(decks: { loaded: boolean; playing: boolean; outGain: number }[], shown: number[], lastLoaded: number | null): number | null {
  let best: number | null = null;
  for (const d of shown) {
    const x = decks[d];
    if (!x?.playing || !x.loaded) continue;
    if (best === null || x.outGain > decks[best].outGain) best = d;
  }
  if (best !== null) return best;
  return lastLoaded !== null && shown.includes(lastLoaded) && decks[lastLoaded]?.loaded ? lastLoaded : null;
}

/** A deck to put the next track on: an empty one first, else one that
 * does not play; never `except` (the one playing out). */
export function freeDeck(decks: { playing: boolean; loaded: boolean }[], shown: number[], except: number | null = null): number | null {
  const ok = shown.filter((d) => d !== except && !decks[d]?.playing);
  return ok.find((d) => !decks[d]?.loaded) ?? ok[0] ?? null;
}

/** Whether to ask the catalogue again: another song, the tempo heard moved
 * by half a BPM or more, or the key heard changed. (Asking again for the
 * same song only orders it again: the lookup is kept.) */
export function shouldAsk(
  prev: { key: string; bpm: number | null; camelot: string | null } | null,
  next: { key: string; bpm: number | null; camelot: string | null },
): boolean {
  if (!prev || prev.key !== next.key || prev.camelot !== next.camelot) return true;
  if ((prev.bpm == null) !== (next.bpm == null)) return true;
  return prev.bpm != null && next.bpm != null && Math.abs(prev.bpm - next.bpm) >= 0.5;
}
