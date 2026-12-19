// The sample editor's choices, as the window shows them (no Tauri here:
// tested with node).

export type Follow = "flat" | "pitched" | "syncStart" | "syncLock";
export type KeyMatch = "off" | "compatible" | "exact";

/** Stems in the engine's order; bit k is stem k. */
export const STEMS = [
  { bit: 1, label: "Вокал" },
  { bit: 2, label: "Мелодия" },
  { bit: 4, label: "Бас" },
  { bit: 8, label: "Бочка" },
  { bit: 16, label: "Хэты" },
];
export const ALL_STEMS = 31;

/** Stems heard: 0 is all of them. */
export const stemsHeard = (mask: number) => (mask & ALL_STEMS) || ALL_STEMS;

/** One stem switched; switching off the last one heard gives all back,
 *  and all of them is 0. */
export function toggleStem(mask: number, bit: number): number {
  const next = stemsHeard(mask) ^ bit;
  return next === 0 || next === ALL_STEMS ? 0 : next;
}

export function stemsLabel(mask: number): string {
  const m = stemsHeard(mask);
  if (m === ALL_STEMS) return "весь звук";
  return STEMS.filter((s) => m & s.bit)
    .map((s) => s.label.toLowerCase())
    .join(", ");
}

export const FOLLOWS: { id: Follow; label: string; help: string; loopOnly: boolean; needsBpm: boolean }[] = [
  { id: "flat", label: "СВОЯ", help: "Своя скорость и высота, деку не слушает", loopOnly: false, needsBpm: false },
  { id: "pitched", label: "ЗА ТЕМПОМ", help: "Быстрее и выше вместе с фейдером темпа деки", loopOnly: false, needsBpm: false },
  { id: "syncStart", label: "СТАРТ В ДОЛЮ", help: "Начинается с той же доли такта, что дека, в её темпе, дальше идёт сам", loopOnly: true, needsBpm: true },
  { id: "syncLock", label: "ДЕРЖАТЬ ДОЛЮ", help: "Всё время на долях деки, в её темпе", loopOnly: true, needsBpm: true },
];

/** How the sample really follows the deck (as the engine plays it). */
export function following(mode: "drop" | "loop", follow: Follow, bpm: number | null): Follow {
  if (mode === "drop") return follow === "pitched" ? "pitched" : "flat";
  if ((follow === "syncStart" || follow === "syncLock") && bpm == null) return "flat";
  return follow;
}

/** The choices that make sense for a mode (and why one does not). */
export function followChoices(mode: "drop" | "loop", bpm: number | null) {
  return FOLLOWS.filter((f) => mode === "loop" || !f.loopOnly).map((f) => ({
    ...f,
    off: f.needsBpm && bpm == null ? "Нужен темп сэмпла" : null,
  }));
}

export const KEY_MATCHES: { id: KeyMatch; label: string; help: string }[] = [
  { id: "off", label: "НЕ ПОДГОНЯТЬ", help: "Сэмпл звучит в своей тональности" },
  { id: "compatible", label: "СОВМЕСТИМАЯ", help: "Ближайшая тональность, что сочетается с декой (соседи на круге Камелота) — сдвиг поменьше" },
  { id: "exact", label: "ТОЧНО", help: "В тональность играющей деки (или её параллельную)" },
];

/** "+2 полутона", "−0.5 полутона", "1 полутон". */
export function semitones(x: number): string {
  const r = Math.round(x * 10) / 10;
  const sign = r > 0 ? "+" : r < 0 ? "−" : "";
  const a = Math.abs(r);
  const n = Number.isInteger(a) ? String(a) : a.toFixed(1);
  const word = !Number.isInteger(a) ? "полутона" : a % 10 === 1 && a % 100 !== 11 ? "полутон" : [2, 3, 4].includes(a % 10) && !(a % 100 >= 12 && a % 100 <= 14) ? "полутона" : "полутонов";
  return `${sign}${n} ${word}`;
}

/** What key matching does now, in a line. */
export function keyState(p: { key: string | null; keyMatch: KeyMatch; shift: number }): string {
  if (p.keyMatch === "off") return "";
  if (!p.key) return "Нужна тональность сэмпла: нажмите «Определить» или впишите";
  if (p.shift === 0) return "Сейчас без сдвига: уже в тон (или ни одна дека не играет)";
  return `Сейчас сдвинут на ${semitones(p.shift)}`;
}

/** "+6 дБ", "−3.5 дБ", "0 дБ". */
export function decibels(x: number): string {
  const r = Math.round(x * 2) / 2;
  return `${r > 0 ? "+" : r < 0 ? "−" : ""}${Math.abs(r)} дБ`;
}

/** A tempo typed in: a number from 20 to 400, or empty for none
 *  (`undefined`: not a tempo). */
export function readBpm(text: string): number | null | undefined {
  const t = text.trim().replace(",", ".");
  if (t === "") return null;
  const v = Number(t);
  return Number.isFinite(v) && v >= 20 && v <= 400 ? Math.round(v * 100) / 100 : undefined;
}
