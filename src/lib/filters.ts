// Smart folders: filters over the whole library, worked out live in the
// browser. Pure functions, tested with `npm test`.
import { keysCompatible } from "./format.ts";
import type { LibraryTrack } from "./types.ts";

export type FieldKind = "text" | "number" | "days" | "key" | "bool";

export interface FieldDef {
  id: string;
  label: string;
  kind: FieldKind;
}

export const FIELDS: FieldDef[] = [
  { id: "title", label: "Название", kind: "text" },
  { id: "artist", label: "Артист", kind: "text" },
  { id: "album", label: "Альбом", kind: "text" },
  { id: "genre", label: "Жанр", kind: "text" },
  { id: "comment", label: "Комментарий", kind: "text" },
  { id: "path", label: "Путь к файлу", kind: "text" },
  { id: "bpm", label: "BPM", kind: "number" },
  { id: "year", label: "Год", kind: "number" },
  { id: "duration", label: "Длина, мин", kind: "number" },
  { id: "rating", label: "Рейтинг", kind: "number" },
  { id: "plays", label: "Проигрываний", kind: "number" },
  { id: "key", label: "Тональность", kind: "key" },
  { id: "added", label: "Добавлен", kind: "days" },
  { id: "lastPlayed", label: "Последний раз звучал", kind: "days" },
  { id: "analyzed", label: "Проанализирован", kind: "bool" },
];

/** Comparisons for each kind of field: id and label. */
export const OPS: Record<FieldKind, { id: string; label: string; values: 0 | 1 | 2 }[]> = {
  text: [
    { id: "contains", label: "содержит", values: 1 },
    { id: "notContains", label: "не содержит", values: 1 },
    { id: "is", label: "равно", values: 1 },
    { id: "startsWith", label: "начинается с", values: 1 },
    { id: "empty", label: "пусто", values: 0 },
  ],
  number: [
    { id: "eq", label: "=", values: 1 },
    { id: "lt", label: "меньше", values: 1 },
    { id: "gt", label: "больше", values: 1 },
    { id: "between", label: "от … до", values: 2 },
    { id: "empty", label: "не задано", values: 0 },
  ],
  days: [
    { id: "within", label: "за последние … дней", values: 1 },
    { id: "notWithin", label: "не за последние … дней", values: 1 },
    { id: "never", label: "никогда", values: 0 },
  ],
  key: [
    { id: "is", label: "равна", values: 1 },
    { id: "compatible", label: "совместима с", values: 1 },
    { id: "empty", label: "не определена", values: 0 },
  ],
  bool: [
    { id: "yes", label: "да", values: 0 },
    { id: "no", label: "нет", values: 0 },
  ],
};

export interface Condition {
  field: string;
  op: string;
  value?: string;
  value2?: string;
}

/** Order before taking the first `limit` tracks (newest / most first). */
export type RuleOrder = "added" | "lastPlayed" | "plays";

export interface Rule {
  match: "all" | "any";
  conditions: Condition[];
  limit?: number | null;
  order?: RuleOrder | null;
}

export const EMPTY_RULE: Rule = { match: "all", conditions: [{ field: "genre", op: "contains", value: "" }], limit: null, order: null };

export function fieldDef(id: string): FieldDef {
  return FIELDS.find((f) => f.id === id) ?? FIELDS[0];
}

/** Read a stored rule, or null when it is not one. */
export function parseRule(json: string | null | undefined): Rule | null {
  if (!json) return null;
  try {
    const r = JSON.parse(json);
    if (!r || !Array.isArray(r.conditions)) return null;
    return { match: r.match === "any" ? "any" : "all", conditions: r.conditions, limit: r.limit ?? null, order: r.order ?? null };
  } catch {
    return null;
  }
}

function num(s: string | undefined): number | null {
  if (s == null || s.trim() === "") return null;
  const n = Number(s.replace(",", "."));
  return Number.isFinite(n) ? n : null;
}

function fieldValue(t: LibraryTrack, field: string): string | number | boolean | null {
  switch (field) {
    case "duration":
      return t.duration ? t.duration / 60 : null;
    case "key":
      return t.camelot;
    case "rating":
      return t.rating || null;
    default:
      return (t as unknown as Record<string, string | number | boolean | null>)[field] ?? null;
  }
}

/** Does `t` meet one condition? `now` in Unix seconds. */
export function matches(t: LibraryTrack, c: Condition, now: number): boolean {
  const def = fieldDef(c.field);
  const x = fieldValue(t, def.id);
  switch (def.kind) {
    case "text": {
      const hay = String(x ?? "").toLowerCase();
      const v = (c.value ?? "").trim().toLowerCase();
      switch (c.op) {
        case "notContains":
          return !v || !hay.includes(v);
        case "is":
          return hay === v;
        case "startsWith":
          return hay.startsWith(v);
        case "empty":
          return hay === "";
        default:
          return hay.includes(v);
      }
    }
    case "number": {
      if (c.op === "empty") return x == null;
      const n = typeof x === "number" ? x : null;
      const v = num(c.value);
      if (n == null || v == null) return false;
      switch (c.op) {
        case "lt":
          return n < v;
        case "gt":
          return n > v;
        case "between": {
          const w = num(c.value2) ?? v;
          return n >= Math.min(v, w) && n <= Math.max(v, w);
        }
        default:
          return Math.abs(n - v) < 0.5;
      }
    }
    case "days": {
      const ts = typeof x === "number" && x > 0 ? x : null;
      if (c.op === "never") return ts == null;
      const days = num(c.value) ?? 0;
      const since = now - days * 86400;
      return c.op === "notWithin" ? ts == null || ts < since : ts != null && ts >= since;
    }
    case "key": {
      const code = typeof x === "string" ? x : null;
      const v = (c.value ?? "").trim().toUpperCase();
      if (c.op === "empty") return !code;
      if (c.op === "compatible") return keysCompatible(code, v);
      return code?.toUpperCase() === v;
    }
    case "bool":
      return c.op === "no" ? !x : !!x;
  }
}

/** The tracks a rule picks, in its order. */
export function applyRule(tracks: LibraryTrack[], rule: Rule, now: number): LibraryTrack[] {
  const conds = rule.conditions.filter((c) => FIELDS.some((f) => f.id === c.field));
  let out = conds.length
    ? tracks.filter((t) => (rule.match === "any" ? conds.some((c) => matches(t, c, now)) : conds.every((c) => matches(t, c, now))))
    : [...tracks];
  if (rule.order) {
    const key = rule.order;
    out = out.sort((a, b) => (b[key] ?? 0) - (a[key] ?? 0));
  }
  if (rule.limit && rule.limit > 0) out = out.slice(0, rule.limit);
  return out;
}

// ------------------------------------------------------ built-in folders --

/** The deck the DJ is mixing into, for "compatible". */
export interface Reference {
  bpm: number | null;
  camelot: string | null;
}

export interface SmartContext {
  now: number;
  ref: Reference | null;
}

/** Built-in smart folders: id, name, and the tracks (in order). */
export const SMART: { id: string; label: string; title: string; pick: (tracks: LibraryTrack[], ctx: SmartContext) => LibraryTrack[] }[] = [
  {
    id: "compatible",
    label: "Совместимые",
    title: "Подходят к играющей деке: BPM ±4 и совместимая тональность",
    pick: (tracks, { ref }) =>
      ref?.bpm && ref.camelot
        ? tracks.filter((t) => t.bpm != null && Math.abs(t.bpm - ref.bpm!) <= 4 && keysCompatible(t.camelot, ref.camelot))
        : [],
  },
  {
    id: "recent",
    label: "Недавно добавленные",
    title: "50 последних добавленных",
    pick: (tracks) => applyRule(tracks, { match: "all", conditions: [], order: "added", limit: 50 }, 0),
  },
  {
    id: "lastPlayed",
    label: "Недавно звучали",
    title: "50 последних сыгранных",
    pick: (tracks) => applyRule(tracks.filter((t) => t.lastPlayed), { match: "all", conditions: [], order: "lastPlayed", limit: 50 }, 0),
  },
  {
    id: "mostPlayed",
    label: "Часто играемые",
    title: "50 самых сыгранных",
    pick: (tracks) => applyRule(tracks.filter((t) => t.plays > 0), { match: "all", conditions: [], order: "plays", limit: 50 }, 0),
  },
  {
    id: "neverPlayed",
    label: "Ни разу не звучали",
    title: "Треки, которые ещё не играли",
    pick: (tracks) => tracks.filter((t) => !t.plays),
  },
  {
    id: "duplicates",
    label: "Дубликаты",
    title: "Одинаковые артист и название",
    pick: duplicates,
  },
];

function normal(s: string): string {
  return s
    .toLowerCase()
    .replace(/\((original|extended)? ?mix\)/g, "")
    .replace(/[^\p{L}\p{N}]+/gu, "");
}

/** Tracks whose artist and title match another's, next to each other. */
export function duplicates(tracks: LibraryTrack[]): LibraryTrack[] {
  const groups = new Map<string, LibraryTrack[]>();
  for (const t of tracks) {
    const k = `${normal(t.artist)}|${normal(t.title)}`;
    if (k === "|") continue;
    const g = groups.get(k);
    if (g) g.push(t);
    else groups.set(k, [t]);
  }
  return [...groups.entries()]
    .filter(([, g]) => g.length > 1)
    .sort(([a], [b]) => a.localeCompare(b))
    .flatMap(([, g]) => g);
}

/** Genres in the library with their counts, most first. */
export function genres(tracks: LibraryTrack[]): { name: string; count: number }[] {
  const m = new Map<string, { name: string; count: number }>();
  for (const t of tracks) {
    const name = t.genre.trim();
    if (!name) continue;
    const k = name.toLowerCase();
    const g = m.get(k);
    if (g) g.count++;
    else m.set(k, { name, count: 1 });
  }
  return [...m.values()].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

/** Decades with tracks ("1990"), newest first. */
export function decades(tracks: LibraryTrack[]): { decade: number; count: number }[] {
  const m = new Map<number, number>();
  for (const t of tracks) {
    if (!t.year || t.year < 1900) continue;
    const d = Math.floor(t.year / 10) * 10;
    m.set(d, (m.get(d) ?? 0) + 1);
  }
  return [...m.entries()].map(([decade, count]) => ({ decade, count })).sort((a, b) => b.decade - a.decade);
}

/** The tracks of a built-in folder id: a SMART id, "genre:House" or "decade:1990". */
export function smartTracks(id: string, tracks: LibraryTrack[], ctx: SmartContext): LibraryTrack[] {
  if (id.startsWith("genre:")) {
    const g = id.slice(6).toLowerCase();
    return tracks.filter((t) => t.genre.trim().toLowerCase() === g);
  }
  if (id.startsWith("decade:")) {
    const d = Number(id.slice(7));
    return tracks.filter((t) => t.year != null && t.year >= d && t.year < d + 10);
  }
  return SMART.find((s) => s.id === id)?.pick(tracks, ctx) ?? [];
}

export function smartLabel(id: string): string {
  if (id.startsWith("genre:")) return id.slice(6);
  if (id.startsWith("decade:")) return `${id.slice(7)}-е`;
  return SMART.find((s) => s.id === id)?.label ?? id;
}
