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
