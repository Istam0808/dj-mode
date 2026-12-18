// The track cleaner's edits, as the window handles them (no Tauri here:
// tested with node). Times are seconds in the original track.

export type Hide = "reverse" | "voice" | "silence";

export type Edit =
  | { start: number; end: number; kind: "cut" }
  | { start: number; end: number; kind: "repeat"; times: number }
  | { start: number; end: number; kind: "censor"; how: Hide };

export type Tool = Edit["kind"];

export const TOOLS: { tool: Tool; label: string; color: string; beats: number }[] = [
  { tool: "censor", label: "Цензура", color: "#ff4d5e", beats: 1 },
  { tool: "cut", label: "Вырезать", color: "#ffc23d", beats: 4 },
  { tool: "repeat", label: "Повторить", color: "#3ee08f", beats: 4 },
];

export const HIDES: { how: Hide; label: string; help: string }[] = [
  { how: "reverse", label: "Задом наперёд", help: "кусок играет задом наперёд" },
  { how: "voice", label: "Без голоса", help: "музыка остаётся, голос убирается (стемы)" },
  { how: "silence", label: "Тишина", help: "кусок звучит тишиной" },
];

/** Shortest edit, in seconds (as the app checks). */
export const MIN_LEN = 0.05;

export const toolOf = (t: Tool) => TOOLS.find((x) => x.tool === t)!;

/** BPM and first beat: where beats are. */
export type Grid = [number, number] | null;

export function beatLen(grid: Grid): number | null {
  return grid && grid[0] > 0 ? 60 / grid[0] : null;
}

/** The beat nearest `t` (or `t` with no grid). */
export function nearestBeat(t: number, grid: Grid): number {
  const b = beatLen(grid);
  if (!grid || !b) return t;
  return grid[1] + Math.round((t - grid[1]) / b) * b;
}

/** The beat at or just before `t`. */
export function beatBefore(t: number, grid: Grid): number {
  const b = beatLen(grid);
  if (!grid || !b) return t;
  return grid[1] + Math.floor((t - grid[1]) / b + 1e-6) * b;
}

/** In order of time. */
export function sorted(edits: Edit[]): Edit[] {
  return [...edits].sort((a, b) => a.start - b.start);
}

/** The edit covering `t`, by index. */
export function editAt(edits: Edit[], t: number): number {
  return edits.findIndex((e) => t >= e.start && t < e.end);
}

/** A new edit of `tool` over [start, end) (end: the tool's usual length
 * from `start`), kept clear of the others and inside the track; null if
 * there is no room. */
export function make(tool: Tool, start: number, end: number | null, edits: Edit[], grid: Grid, duration: number): Edit | null {
  const b = beatLen(grid) ?? 0.5;
  let a = Math.max(0, Math.min(start, duration));
  let z = end ?? a + toolOf(tool).beats * b;
  if (z < a) [a, z] = [z, a];
  // Not into the next edit, nor from inside the previous one.
  for (const e of edits) {
    if (a >= e.start && a < e.end) return null;
    if (e.start >= a && e.start < z) z = e.start;
  }
  z = Math.min(z, duration);
  if (z - a < MIN_LEN) return null;
  switch (tool) {
    case "cut":
      return { start: a, end: z, kind: "cut" };
    case "repeat":
      return { start: a, end: z, kind: "repeat", times: 2 };
    case "censor":
      return { start: a, end: z, kind: "censor", how: "reverse" };
  }
}

/** Edit `i` moved to [start, end), if that keeps clear of the others. */
export function moved(edits: Edit[], i: number, start: number, end: number, duration: number): Edit[] | null {
  const a = Math.max(0, start);
  const z = Math.min(duration, end);
  if (z - a < MIN_LEN) return null;
  if (edits.some((e, k) => k !== i && a < e.end && z > e.start)) return null;
  return edits.map((e, k) => (k === i ? { ...e, start: a, end: z } : e));
}

/** How long the edited track plays. */
export function lengthAfter(edits: Edit[], duration: number): number {
  let len = duration;
  for (const e of edits) {
    if (e.kind === "cut") len -= e.end - e.start;
    if (e.kind === "repeat") len += (e.times - 1) * (e.end - e.start);
  }
  return Math.max(0, len);
}

/** What goes in brackets after the new track's title. */
export function labelFor(edits: Edit[]): string {
  if (edits.length && edits.every((e) => e.kind === "censor")) return "Clean";
  if (edits.some((e) => e.kind === "repeat") && !edits.some((e) => e.kind === "cut")) return "Extended";
  return "Edit";
}

/** "1 доля", "2 доли", "8 долей". */
export function beats(n: number): string {
  const r = Math.round(n * 100) / 100;
  if (!Number.isInteger(r)) return `${r.toFixed(2).replace(/0$/, "")} доли`;
  const ten = r % 10;
  const teen = r % 100 >= 11 && r % 100 <= 14;
  return `${r} ${ten === 1 && !teen ? "доля" : ten >= 2 && ten <= 4 && !teen ? "доли" : "долей"}`;
}

/** Its length: in beats with a grid, else in seconds. */
export function span(e: Edit, grid: Grid): string {
  const b = beatLen(grid);
  const len = e.end - e.start;
  return b ? beats(len / b) : `${len.toFixed(2)} с`;
}

/** One line on what it does. */
export function describe(e: Edit, grid: Grid): string {
  const len = span(e, grid);
  switch (e.kind) {
    case "cut":
      return `Вырезать ${len}`;
    case "repeat":
      return `Повторить ${len} ×${e.times}`;
    case "censor":
      return `Цензура ${len}: ${HIDES.find((h) => h.how === e.how)!.label.toLowerCase()}`;
  }
}
