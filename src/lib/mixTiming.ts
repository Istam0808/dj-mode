// Mix timing in words: the planner (Rust) says when and why, this says it
// in Russian. Pure, so it is tested without the app.
import { formatTime, plural } from "./format.ts";
import type { KeyMatch, MixAdvice, MixWhy, Part } from "./types.ts";

const PARTS: Record<Part, string> = { intro: "ИНТРО", main: "ОСНОВА", break: "БРЕЙК", drop: "ДРОП", outro: "АУТРО" };

export function partLabel(p: Part): string {
  return PARTS[p];
}

/** A number as read: whole, else to a tenth with a comma. */
function num(x: number): string {
  const r = Math.round(x * 10) / 10;
  return Number.isInteger(r) ? String(r) : r.toFixed(1).replace(".", ",");
}

/** "1 такт", "4 такта", "8 тактов"; beats off the bar: "6 долей". */
export function barsLabel(beats: number): string {
  const bars = Math.round(beats / 4);
  if (Math.abs(beats / 4 - bars) < 1e-6) return `${bars} ${plural(bars, "такт", "такта", "тактов")}`;
  const b = Math.round(beats * 10) / 10;
  // A fraction takes "доли": "2,5 доли".
  return `${num(b)} ${Number.isInteger(b) ? plural(b, "доля", "доли", "долей") : "доли"}`;
}

const WHY: Record<Exclude<MixWhy, "hand">, string> = {
  outro: "начало аутро",
  phrase: "граница фразы",
  bar: "граница такта",
  late: "ближайшая граница — запланированное время прошло",
  drop: "дроп B совпадёт с концом перехода",
  intro: "с начала интро — оно короче перехода",
  firstBar: "с первого такта",
  cue: "с кью-точки",
};

/** Why a mix starts (`side` "out", in A) or enters (`side` "in", in B) there. */
export function whyText(w: MixWhy, side: "out" | "in" = "out"): string {
  return w === "hand" ? `точка Mix ${side}` : WHY[w];
}

/** What is left until the mix starts, for the chip on deck A: time while
 * it is far (as heard, with A's tempo), bars once it is close. */
export function countdown(
  outAt: number,
  len: number,
  pos: number,
  tempo: number,
  barsLeft: number | null,
): { kind: "secs" | "bars" | "now" | "late"; text: string } {
  if (pos >= outAt + len) return { kind: "late", text: "↘ поздно" };
  if (pos >= outAt) return { kind: "now", text: "↘ сейчас" };
  if (barsLeft != null && barsLeft <= 8) return { kind: "bars", text: `↘ ${Math.max(1, Math.ceil(barsLeft - 1e-6))} т.` };
  return { kind: "secs", text: `↘ ${formatTime((outAt - pos) / Math.max(0.01, 1 + tempo))}` };
}

/** The planner (mixplan.rs) takes a start less than this many seconds
 * ahead of A's playhead as gone by, and plans a later one. */
export const LATE_SECS = 2;

/** The playhead is at or in the blend: asked now, the planner would only
 * plan a later mix than the one being played (slack for the asking). */
export function inBlend(a: MixAdvice, pos: number): boolean {
  return pos >= a.outAt - LATE_SECS - 0.5 && pos < a.outAt + a.len;
}

/** The soonest start the planner would plan again once the playhead
 * reaches it: one more than LATE_SECS ahead. One already behind stays as
 * it is (a plain plan), so waiting for it would ask again and again. */
export function nextStart(plans: Iterable<MixAdvice | null>, pos: number): number | null {
  let next: number | null = null;
  for (const a of plans) if (a && a.outAt > pos + LATE_SECS && (next == null || a.outAt < next)) next = a.outAt;
  return next;
}

/** "3:44 → 0:32 · 8 т.": where A mixes out, where B comes in, how long. */
export function mixLine(a: MixAdvice): string {
  const at = formatTime(a.outAt) + (a.inAt != null ? ` → ${formatTime(a.inAt)}` : "");
  if (a.bars != null) return `${at} · ${num(a.bars)} т.`;
  return a.len >= 0.5 ? `${at} · ${Math.round(a.len)} с` : at;
}

/** How B's key sits against what is heard on A (as the picks say it). */
const KEYS: Record<KeyMatch, string> = {
  same: "тот же тон",
  adjacent: "соседний тон",
  relative: "параллельный лад",
  boost: "тон +2: подъём",
  drop: "тон −2: спад",
  diagonal: "тон по диагонали",
  semitone: "на полтона выше",
};

const signed = (x: number, digits: number) => `${x > 0 ? "+" : "−"}${Math.abs(x).toFixed(digits)}`;

/** Tempo and key of B against A: «Темп B −1.6 % · тональность: соседний
 * тон», plus what to do when keys clash or the tempo moves the pitch
 * (not the Key Lock hint while B's Key Lock is on). */
export function adviceLine(a: MixAdvice, keyLockOn: boolean): string {
  const out: string[] = [];
  if (a.shift != null) {
    const tempo = Math.abs(a.shift) < 0.05 ? "0" : signed(a.shift, 1);
    out.push(`Темп B ${tempo} %${a.half ? ", вдвое" : ""}`);
  }
  if (a.key) out.push(`тональность: ${KEYS[a.key]}`);
  if (a.clash) {
    const fix = a.keyFix ? ` — Key Match на B ${signed(a.keyFix, 0)} ${plural(Math.abs(a.keyFix), "полутон", "полутона", "полутонов")}` : "";
    out.push(`тональности не сочетаются${fix}`);
  } else if (a.keyLock && !keyLockOn) {
    out.push("включите Key Lock на B");
  }
  return out.join(" · ");
}

/** Which phrase the playhead is in, counted from 1, of how many. */
export function phraseAt(phrases: number[], pos: number): { n: number; of: number } | null {
  // A little slack: the playhead is extrapolated between status updates.
  let n = 0;
  while (n < phrases.length && phrases[n] <= pos + 0.02) n++;
  return n ? { n, of: phrases.length } : null;
}

/** Which deck mixes into which. Automix: its deck into the other one.
 * Otherwise from the loudest deck playing into the deck loaded last that
 * is analysed and waits (not playing). `loadOrder`: decks, the latest last. */
export function mixPair(
  decks: { loaded: boolean; playing: boolean; outGain: number; analysed: boolean }[],
  shown: number[],
  loadOrder: number[],
  automix: { on: boolean; deck: number | null } | null,
): { from: number; to: number | null } | null {
  if (automix?.on && automix.deck != null && automix.deck < 2) return { from: automix.deck, to: 1 - automix.deck };
  let from: number | null = null;
  for (const d of shown) {
    const x = decks[d];
    if (!x?.loaded || !x.playing) continue;
    if (from === null || x.outGain > decks[from].outGain) from = d;
  }
  if (from === null) return null;
  const waits = (d: number) => d !== from && shown.includes(d) && !!decks[d]?.loaded && decks[d].analysed && !decks[d].playing;
  // Latest load first, then decks loaded before anyone was watching.
  const order = [...loadOrder].reverse().concat(shown);
  return { from, to: order.find(waits) ?? null };
}
