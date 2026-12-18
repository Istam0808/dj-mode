// The lyrics editor's text: lines with or without times, read from and
// written as LRC. Pure functions, tested with `npm test`.

export interface LyricRow {
  /** Seconds, or none yet. */
  t: number | null;
  /** The line as written (word times "<01:02.50>" kept). */
  text: string;
}

export interface LyricDoc {
  /** Tag lines kept as they are ("[ar:…]", "[ti:…]"). */
  head: string[];
  rows: LyricRow[];
}

const TIME = /^\s*\[(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)\]/;
const WORD = /<(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)>/g;
const META = /^\s*\[([a-z#][a-z0-9_ #-]*):(.*)\]\s*$/i;

function secs(m: string, s: string): number {
  return Number(m) * 60 + Number(s.replace(":", "."));
}

/** "01:02.50" */
export function lrcTime(t: number): string {
  const cs = Math.max(0, Math.round(t * 100));
  const m = Math.floor(cs / 6000);
  const s = Math.floor((cs % 6000) / 100);
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}.${String(cs % 100).padStart(2, "0")}`;
}

/**
 * The rows of a text: LRC lines (several times on a line make several
 * rows), plain lines without times, blank lines left out. An offset tag is
 * worked into the times, so what is written is what is heard. All timed:
 * in time order.
 */
export function readLyrics(src: string): LyricDoc {
  const head: string[] = [];
  const rows: LyricRow[] = [];
  let offset = 0;
  for (const line of src.replace(/^﻿/, "").split(/\r?\n/)) {
    const meta = META.exec(line);
    if (meta && !TIME.test(line)) {
      if (meta[1].toLowerCase() === "offset") offset = Number(meta[2].trim()) / 1000 || 0;
      else head.push(line.trim());
      continue;
    }
    const times: number[] = [];
    let rest = line;
    for (;;) {
      const m = TIME.exec(rest);
      if (!m) break;
      times.push(secs(m[1], m[2]));
      rest = rest.slice(m[0].length);
    }
    const text = rest.trim();
    if (!times.length) {
      if (text) rows.push({ t: null, text });
      continue;
    }
    for (const t of times) rows.push({ t: Math.max(0, t - offset), text: offset ? shiftWords(text, -offset) : text });
  }
  if (rows.length && rows.every((r) => r.t != null)) rows.sort((a, b) => a.t! - b.t!);
  return { head, rows };
}

/** The LRC to save. */
export function writeLyrics(doc: LyricDoc): string {
  const lines = [...doc.head, ...doc.rows.map((r) => (r.t == null ? r.text : `[${lrcTime(r.t)}]${r.text}`))];
  return lines.join("\n") + "\n";
}

/** Move the word times in a line by `by` seconds. */
export function shiftWords(text: string, by: number): string {
  if (!by) return text;
  return text.replace(WORD, (_, m: string, s: string) => `<${lrcTime(Math.max(0, secs(m, s) + by))}>`);
}

/** The line as shown: without word times. */
export function plainText(text: string): string {
  return text.replace(WORD, "").replace(/\s+/g, " ").trim();
}

/** Give row `i` a time (its word times move with it); none to clear it. */
export function setTime(doc: LyricDoc, i: number, t: number | null): LyricDoc {
  const row = doc.rows[i];
  if (!row) return doc;
  const t2 = t == null ? null : Math.max(0, Math.round(t * 100) / 100);
  const text = row.t != null && t2 != null ? shiftWords(row.text, t2 - row.t) : row.text;
  const rows = doc.rows.slice();
  rows[i] = { t: t2, text };
  return { ...doc, rows };
}

/** The row to time after row `i`: the next without a time, else the next. */
export function nextRow(rows: LyricRow[], i: number): number {
  for (let k = i + 1; k < rows.length; k++) if (rows[k].t == null) return k;
  return Math.min(i + 1, rows.length - 1);
}

/** The row being sung at `time`: the last timed one begun (-1: none). */
export function rowAt(rows: LyricRow[], time: number): number {
  let found = -1;
  let latest = -Infinity;
  rows.forEach((r, i) => {
    if (r.t != null && r.t <= time && r.t >= latest) {
      latest = r.t;
      found = i;
    }
  });
  return found;
}

/** Rows timed earlier than a timed row above them. */
export function outOfOrder(rows: LyricRow[]): Set<number> {
  const out = new Set<number>();
  let last = -Infinity;
  rows.forEach((r, i) => {
    if (r.t == null) return;
    if (r.t < last) out.add(i);
    else last = r.t;
  });
  return out;
}
