// The event scheduler in words and on the timeline (no Tauri here: tested
// with node).
import type { ScheduleAct, ScheduleEvent, ScheduleUpcoming } from "./types.ts";

export type Unit = "s" | "min" | "h";

export const UNITS: { unit: Unit; label: string; secs: number }[] = [
  { unit: "s", label: "с", secs: 1 },
  { unit: "min", label: "мин", secs: 60 },
  { unit: "h", label: "ч", secs: 3600 },
];

/** A length as a number and the largest unit it fits whole. */
export function split(secs: number): { n: number; unit: Unit } {
  for (const u of [...UNITS].reverse()) {
    if (secs >= u.secs && secs % u.secs === 0) return { n: secs / u.secs, unit: u.unit };
  }
  return { n: secs, unit: "s" };
}

export function join(n: number, unit: Unit): number {
  const u = UNITS.find((x) => x.unit === unit) ?? UNITS[0];
  return Number.isFinite(n) ? Math.max(0, Math.round(n * u.secs)) : 0;
}

const two = (n: number) => String(n).padStart(2, "0");

/** "22:30" from minutes after midnight. */
export function clock(minute: number): string {
  const m = ((Math.round(minute) % 1440) + 1440) % 1440;
  return `${two(Math.floor(m / 60))}:${two(m % 60)}`;
}

/** Minutes after midnight from "22:30" or "7:05"; null if it is no time. */
export function parseClock(s: string): number | null {
  const m = /^\s*(\d{1,2})[:.](\d{2})\s*$/.exec(s);
  if (!m) return null;
  const h = Number(m[1]);
  const min = Number(m[2]);
  return h < 24 && min < 60 ? h * 60 + min : null;
}

/** A length in words: "30 с", "5 мин", "1 ч 30 мин". */
export function length(secs: number): string {
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s} с`;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rest = s % 60;
  const parts = [];
  if (h) parts.push(`${h} ч`);
  if (m) parts.push(`${m} мин`);
  if (rest && !h) parts.push(`${rest} с`);
  return parts.join(" ");
}

/** How long until: "0:42", "12:05", "1 ч 20 мин". */
export function countdown(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s >= 3600) return length(s - (s % 60));
  return `${Math.floor(s / 60)}:${two(s % 60)}`;
}

/** The time of day of unix seconds, here. */
export function timeOf(unix: number): string {
  const d = new Date(unix * 1000);
  return `${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** "1 раз", "3 раза", "12 раз". */
export function times(n: number): string {
  const ten = n % 10;
  const few = ten >= 2 && ten <= 4 && (n % 100 < 12 || n % 100 > 14);
  return `${n} ${few ? "раза" : "раз"}`;
}

/** What it does, in a word or two. */
export function actLabel(a: ScheduleAct): string {
  switch (a.kind) {
    case "track":
      return "Трек";
    case "text":
      return "Текст на экране";
    case "script":
      return "Скрипт";
    case "announce":
      return "Анонс";
    case "slides":
      return "Слайды";
  }
}

/** An act of this kind, still empty. */
export function emptyAct(kind: ScheduleAct["kind"]): ScheduleAct {
  switch (kind) {
    case "track":
      return { kind, path: "" };
    case "text":
      return { kind, text: "" };
    case "script":
      return { kind, script: "", end: "" };
    case "announce":
      return { kind, text: "", file: null };
    case "slides":
      return { kind };
  }
}

/** Enough is filled in for it to do something. */
export function actReady(a: ScheduleAct): boolean {
  switch (a.kind) {
    case "track":
      return !!a.path;
    case "text":
      return !!a.text.trim();
    case "script":
      return !!a.script.trim();
    case "announce":
      return !!a.file || !!a.text.trim();
    case "slides":
      return true;
  }
}

/** It ends by itself: there is nothing to stop. */
export const endsItself = (a: ScheduleAct): boolean => a.kind === "announce";

/** What it is about, in its own words. */
function actText(a: ScheduleAct): string {
  switch (a.kind) {
    case "track":
      return fileName(a.path);
    case "text":
      return a.text;
    case "script":
      return a.script;
    case "announce":
      return a.text || (a.file ? fileName(a.file) : "");
    case "slides":
      return "Показать слайды";
  }
}

/** The file's name without the folder and the extension. */
export function fileName(path: string): string {
  const name = path.split(/[\\/]/).pop() ?? path;
  return name.replace(/\.[^.]+$/, "") || name;
}

/** Its name, or what it does when it has none. */
export function eventName(e: ScheduleEvent): string {
  if (e.name) return e.name;
  const s = actText(e.act);
  return s.length > 40 ? `${s.slice(0, 39)}…` : s || "Без имени";
}

/** When, for how long and how often, in one line. */
export function describe(e: ScheduleEvent): string {
  const parts = [e.when.kind === "at" ? `в ${clock(e.when.minute)}` : e.when.secs > 0 ? `через ${length(e.when.secs)}` : "сразу"];
  if (e.stop.kind === "for") parts.push(`на ${length(e.stop.secs)}`);
  if (e.stop.kind === "until") parts.push(`до ${clock(e.stop.minute)}`);
  if (e.repeat.every > 0) {
    parts.push(`каждые ${length(e.repeat.every)}${e.repeat.times > 0 ? `, ${times(e.repeat.times)}` : ""}`);
  }
  return parts.join(" · ");
}

export interface Mark {
  /** Unix seconds. */
  at: number;
  until: number | null;
  /** Percent of the timeline. */
  left: number;
  width: number;
}

/** A start this many seconds ago still shows, at the start of the timeline
 * (one "right away" has just gone by). */
const JUST = 60;

/** The starts on a timeline from `from` over `span` seconds, by event. */
export function lay(upcoming: ScheduleUpcoming[], from: number, span: number): Map<number, Mark[]> {
  const out = new Map<number, Mark[]>();
  const pc = (t: number) => ((Math.min(Math.max(t, from), from + span) - from) / span) * 100;
  for (const u of upcoming) {
    if (u.at > from + span || (u.until ?? u.at + JUST) < from) continue;
    const left = pc(u.at);
    const width = u.until == null ? 0 : pc(u.until) - left;
    const list = out.get(u.id) ?? [];
    list.push({ at: u.at, until: u.until, left, width });
    out.set(u.id, list);
  }
  return out;
}

/** Full hours on the timeline (every `step` hours), here. */
export function ticks(from: number, span: number, step = 1): { left: number; label: string }[] {
  const d = new Date(from * 1000);
  d.setMinutes(0, 0, 0);
  const out = [];
  for (let i = 0; i < 48; i++) {
    d.setHours(d.getHours() + 1);
    const t = d.getTime() / 1000;
    if (t >= from + span) break;
    if (d.getHours() % step === 0) out.push({ left: ((t - from) / span) * 100, label: timeOf(t) });
  }
  return out;
}

/** A new event, as the editor starts it. */
export function blank(): ScheduleEvent {
  return {
    id: 0,
    name: "",
    act: { kind: "text", text: "" },
    when: { kind: "after", secs: 300 },
    stop: { kind: "never" },
    repeat: { every: 0, times: 0 },
    on: true,
  };
}
