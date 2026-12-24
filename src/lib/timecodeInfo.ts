// Timecode vinyl: its modes, the record's speed and the needle's place in
// words, which record is on, learning one. Without Tauri: tested by node.
import { plural } from "./format.ts";
import type { TimecodeDeck, TimecodeMode, TimecodeRecord } from "./types.ts";

/** `short`: on the deck's badge. */
export const TIMECODE_MODES: { id: TimecodeMode; label: string; short: string; help: string }[] = [
  { id: "relative", label: "Относительный", short: "DVS", help: "С пластинки берутся скорость и направление, место иглы не важно" },
  { id: "absolute", label: "По игле", short: "DVS игла", help: "Трек всегда там, где игла: хот-кью, лупы и перемотка его не двигают" },
  { id: "smart", label: "Умный", short: "DVS умн.", help: "Игла, поставленная в другое место, переносит трек туда; хот-кью и лупы работают" },
];

export const NEEDS_CODE = "Нужна пластинка DJ Mode или выученная: у простого тона нет кода места";

export const modeOf = (id: TimecodeMode) => TIMECODE_MODES.find((m) => m.id === id) ?? TIMECODE_MODES[0];

/** The mode after this one, round and round. */
export function nextMode(mode: TimecodeMode): TimecodeMode {
  return TIMECODE_MODES[(TIMECODE_MODES.findIndex((m) => m.id === mode) + 1) % TIMECODE_MODES.length].id;
}

/** The place can be read from this record. */
export function hasCode(d: Pick<TimecodeDeck, "record" | "learned">): boolean {
  return d.record === "own" || (d.record === "learned" && d.learned != null);
}

/** Another record on the deck: only a record with a code has modes. */
export function withRecord(d: TimecodeDeck, record: TimecodeRecord, sound: { tone: number; reverse: boolean }): TimecodeDeck {
  const next = { ...d, ...sound, record };
  return hasCode(next) ? next : { ...next, mode: "relative" };
}

/** Puts another record on a deck: "own", "learned" or the tone of a plain
 * one. How the learned one sounded is kept as it is taken off, so that it
 * comes back the way it was last calibrated. `known`: false when there was
 * nothing to bring back. */
export function recordSwitch() {
  const kept = new Map<number, { tone: number; reverse: boolean }>();
  return (deck: number, d: TimecodeDeck, value: string): { next: TimecodeDeck; known: boolean } => {
    if (d.record === "learned") kept.set(deck, { tone: d.tone, reverse: d.reverse });
    if (value === "own") return { next: withRecord(d, "own", { tone: 1000, reverse: false }), known: true };
    if (value !== "learned") return { next: withRecord(d, "tone", { tone: Number(value), reverse: false }), known: true };
    const sound = kept.get(deck);
    return { next: withRecord(d, "learned", sound ?? { tone: d.tone, reverse: d.reverse }), known: !!sound };
  };
}

/** What `timecode-learn` tells while a record is being learned. */
export interface Learning {
  deck: number;
  phase: "wait" | "listen" | "solve";
  secs: number;
}

export const learningText = (l: Learning) =>
  l.phase === "wait"
    ? "Поставьте иглу в самое начало пластинки и запустите вертушку на 0 %"
    : l.phase === "listen"
      ? `Слушаю пластинку… ${Math.round(l.secs)} с`
      : "Разбираю код…";

/** "код 22 бита" */
export const codeText = (c: { bits: number }) => `код ${c.bits} ${plural(c.bits, "бит", "бита", "бит")}`;

/** What learning needs of the app. */
export interface LearnSide {
  learn(deck: number): Promise<TimecodeDeck>;
  /** Hear how it goes; gives what stops that. */
  hear(on: (l: Learning) => void): Promise<() => void>;
  show(l: Learning | null): void;
  /** The deck as the backend has stored it. */
  learned(deck: number, d: TimecodeDeck): void;
  tell(text: string, bad: boolean): void;
}

/** Learn the record on `deck`, to the end: that takes up to 40 s, and the
 * window it was asked from may be closed by then. */
export async function learnWith(side: LearnSide, deck: number, name: string): Promise<void> {
  let on = true;
  let stop = () => {};
  side.show({ deck, phase: "wait", secs: 0 });
  try {
    stop = await side.hear((l) => on && side.show(l));
    const d = await side.learn(deck);
    side.learned(deck, d);
    side.tell(`${name}: пластинка выучена, ${d.learned ? `${codeText(d.learned)}, ` : ""}тон ${d.tone.toFixed(1)} Гц`, false);
  } catch (e) {
    side.tell(String(e), true);
  } finally {
    on = false;
    stop();
    side.show(null);
  }
}

/** The record's speed as the deck shows its pitch. */
export function speedText(s: number): string {
  if (Math.abs(s) < 0.02) return "стоит";
  if (s < 0) return `назад ${Math.abs(s).toFixed(2)}×`;
  const p = (s - 1) * 100;
  return `${p >= 0 ? "+" : "−"}${Math.abs(p).toFixed(1)}%`;
}

/** The needle's place: "03:27"; the run-in before the start is below 0. */
export function placeText(secs: number): string {
  const s = Math.floor(Math.abs(secs));
  const two = (n: number) => String(n).padStart(2, "0");
  return `${secs <= -1 ? "−" : ""}${two(Math.floor(s / 60))}:${two(s % 60)}`;
}

/** What the record is doing, in a few words. */
export function liveText(d: { speed: number; signal: boolean; code: boolean; locked: boolean; pos: number | null }): string {
  if (!d.signal) return "нет сигнала";
  const speed = speedText(d.speed);
  if (!d.code) return speed;
  return `${speed} · ${d.locked && d.pos !== null ? placeText(d.pos) : "ищу место…"}`;
}
