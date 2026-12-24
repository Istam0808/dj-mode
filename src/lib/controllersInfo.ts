// What the controllers window works out for itself: what was touched while
// learning, a jog's steps per turn, a HID control's place in words. Without
// Tauri: tested by node.
import type { HidDevice, HidFound, HidMap, HidMode, HidView, MidiIncoming, MidiKind, MidiMap, MidiMode } from "./types.ts";

/** How long the second half of a 14-bit fader's value is waited for, ms. */
export const PAIR_WAIT = 150;

/** A 14-bit fader sends its value as controller n (0…31) and n + 32. */
const PAIR = 32;

export function describeMessage(m: { kind: MidiKind; channel: number; number: number }): string {
  const what =
    m.kind === "note" ? `Нота ${m.number}` : m.kind === "cc" ? `CC ${m.number}` : m.kind === "cc14" ? `CC ${m.number} и ${m.number + PAIR}` : "Pitch bend";
  return `${what} · кан. ${m.channel + 1}`;
}

/** What was touched, from the messages that came since «Выучить». Null: wait
 * for more. `waited`: nothing more is coming, so a controller that could be
 * half of a 14-bit fader is just a controller. */
export function learnKind(seen: readonly MidiIncoming[], waited: boolean): MidiIncoming | null {
  // A note off is not what was meant.
  const first = seen.find((m) => m.kind !== "note" || m.down);
  if (!first || first.kind !== "cc") return first ?? null;
  // Learning may begin between the halves: the lower one is first then.
  const msb = first.number < PAIR ? first.number : first.number < 2 * PAIR ? first.number - PAIR : null;
  if (msb === null) return first;
  const half = (number: number) => seen.filter((m) => m.kind === "cc" && m.device === first.device && m.channel === first.channel && m.number === number).pop();
  const hi = half(msb);
  const lo = half(msb + PAIR);
  if (hi && lo) return { ...hi, kind: "cc14", value: (hi.value << 7) | lo.value, down: true };
  return waited ? first : null;
}

/** Steps an encoder's message stands for: forward above 0, back below. */
export function encoderSteps(mode: MidiMode, value: number): number {
  switch (mode) {
    case "twos":
      return value < 64 ? value : value - 128;
    case "offset":
      return value - 64;
    case "sign":
      return value & 64 ? -(value & 63) : value & 63;
    default:
      return 0;
  }
}

/** How far an encoder went in all, whichever way (a hand that slips back a
 * little is taken off). */
export function countSteps(mode: MidiMode, values: readonly number[]): number {
  return Math.abs(values.reduce((sum, v) => sum + encoderSteps(mode, v), 0));
}

/** A row that turns a deck by a jog. */
export function isJog(m: Pick<MidiMap, "mode" | "script">): boolean {
  return m.mode !== "button" && m.mode !== "fader" && /\bjog\b/.test(m.script);
}

/** Steps of the jog that was turned. A jog may have several controls (its
 * top, its side, with Shift), and the other deck's may have been brushed: the
 * one that went furthest counts. */
export function turnSteps(rows: readonly MidiMap[], seen: readonly MidiIncoming[]): number {
  const most = rows.filter(isJog).map((r) =>
    countSteps(
      r.mode,
      seen.filter((m) => (!r.device || m.device === r.device) && m.kind === r.kind && m.channel === r.channel && m.number === r.number).map((m) => m.value),
    ),
  );
  return Math.max(0, ...most);
}

/** Fewer steps than this are a jog that was not turned. */
export const TURN_MIN = 20;
export const TURN_MAX = 100000;

/** The script with the steps per turn given to its `jog`. */
export function withTurn(script: string, steps: number): string {
  return script.replace(/\bjog\b(\s+\d+(\.\d+)?)?/g, `jog ${steps}`);
}

// ----------------------------------------------------------------- HID --

/** Where a control is in the report. Bytes and bits count from 0, as `at`
 * does in a mapping file. */
export function hidPlace({ at, len }: Pick<HidFound, "at" | "len">): string {
  const first = at >> 3;
  const last = (at + len - 1) >> 3;
  const bit = at & 7;
  const bytes = first === last ? `байт ${first}` : `байты ${first}–${last}`;
  if (bit === 0 && len % 8 === 0) return bytes;
  if (len === 1) return `${bytes}, бит ${bit}`;
  if (first === last) return `${bytes}, биты ${bit}–${bit + len - 1}`;
  return `${bytes}, с бита ${bit}, длина ${len}`;
}

/** «Фейдер · байты 7–8»; the report's number only where there are several. */
export function describeHid(f: Pick<HidFound, "report" | "at" | "len" | "mode">): string {
  const what = f.mode === "button" ? "Кнопка" : f.mode === "fader" ? "Фейдер" : "Энкодер";
  return `${what} · ${hidPlace(f)}${f.report ? ` · отчёт ${f.report}` : ""}`;
}

/** What the tick «наоборот» is for with such a control; null: it has none. */
export function invertHelp(mode: HidMode): string | null {
  if (mode === "button") return null;
  return mode === "fader" ? "Наименьшее значение — наверху" : "Для ручки или джога, которые крутят не в ту сторону";
}

/** The row that is this control already, or -1: learned again, it changes
 * its place instead of coming twice. */
export function sameControl(maps: readonly HidMap[], device: string, f: HidFound): number {
  return maps.findIndex((m) => m.device === device && m.report === f.report && m.at < f.at + f.len && f.at < m.at + m.len);
}

/** Two lists of rows are the same, whatever order their fields are in. */
export function sameHidMaps(a: readonly HidMap[], b: readonly HidMap[]): boolean {
  const flat = (m: HidMap) => JSON.stringify([m.device, m.report, m.at, m.len, m.mode, m.min, m.max, m.invert, m.deck, m.script, m.label, m.takeover]);
  return a.length === b.length && a.every((m, i) => flat(m) === flat(b[i]));
}

/** The HID controllers in use: ticked, plugged in and opened. */
export function openHid(view: HidView | null): HidDevice[] {
  return view?.settings.enabled ? view.devices.filter((d) => d.picked && d.connected && !d.error) : [];
}

/** "0a1b" or "0A 1B" → ["0a", "1b"]. */
export function bytesOf(hex: string): string[] {
  return hex.toLowerCase().replace(/[^0-9a-f]/g, "").match(/../g) ?? [];
}

/** Which bytes of a report differ from the one before it. */
export function changedBytes(prev: string | undefined, next: string): number[] {
  if (prev === undefined) return [];
  const was = bytesOf(prev);
  return bytesOf(next).flatMap((b, i) => (b === was[i] ? [] : [i]));
}

/** "https://www.example.com/a.pdf" → "example.com": where a mapping comes from. */
export function sourceHost(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}
