// Timed lyrics in the LRC format: "[01:02.50]A line", several times per
// line allowed, an optional "[offset:+250]" (ms), and word times
// "<01:02.80>word" (the "enhanced" form) for a word-by-word highlight.

export interface LrcWord {
  t: number;
  text: string;
}

export interface LrcLine {
  /** Seconds. */
  t: number;
  /** When the next line begins. */
  end: number;
  text: string;
  /** Word times, if the file has them. */
  words: LrcWord[] | null;
}

const WORD = /<(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)>/g;

function secs(m: string, s: string): number {
  return Number(m) * 60 + Number(s.replace(":", "."));
}

/** The timed lines, in order; none if the text has no times. */
export function parseLrc(src: string): LrcLine[] {
  let offset = 0;
  const lines: { t: number; raw: string }[] = [];
  for (const row of src.split(/\r?\n/)) {
    const off = /^\s*\[offset:\s*([+-]?\d+)\s*\]/i.exec(row);
    if (off) {
      offset = Number(off[1]) / 1000;
      continue;
    }
    const times: number[] = [];
    let rest = row;
    // Time tags at the start of the line (one or more).
    for (;;) {
      const m = /^\s*\[(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)\]/.exec(rest);
      if (!m) break;
      times.push(secs(m[1], m[2]));
      rest = rest.slice(m[0].length);
    }
    for (const t of times) lines.push({ t, raw: rest });
  }
  lines.sort((a, b) => a.t - b.t);
  // A positive offset shows the lyrics sooner.
  return lines.map((l, i) => {
    const t = Math.max(0, l.t - offset);
    const next = lines[i + 1];
    const end = next ? Math.max(t, next.t - offset) : t + 5;
    const words: LrcWord[] = [];
    // split() with the two groups: text, min, sec, text, min, sec, text…
    const parts = l.raw.split(WORD);
    for (let k = 1; k + 1 < parts.length; k += 3) {
      const text = (parts[k + 2] ?? "").replace(/\s+/g, " ");
      if (text.trim()) words.push({ t: Math.max(0, secs(parts[k], parts[k + 1]) - offset), text });
    }
    const text = l.raw.replace(WORD, "").replace(/\s+/g, " ").trim();
    return { t, end, text, words: words.length ? words : null };
  });
}

/** The line sung at `time`: the last that has begun (-1 before the first). */
export function lineAt(lines: LrcLine[], time: number): number {
  let lo = 0;
  let hi = lines.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].t <= time) {
      found = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return found;
}

/** How much of the line is sung, 0…1 (by words if timed, else by time). */
export function sungPart(line: LrcLine, time: number): number {
  if (time <= line.t) return 0;
  if (line.words) {
    const total = line.text.length || 1;
    let done = 0;
    for (let i = 0; i < line.words.length; i++) {
      const w = line.words[i];
      const next = line.words[i + 1]?.t ?? line.end;
      if (time >= next) done += w.text.length;
      else if (time > w.t) done += (w.text.length * (time - w.t)) / Math.max(0.05, next - w.t);
      else break;
    }
    return Math.min(1, done / total);
  }
  return Math.min(1, (time - line.t) / Math.max(0.5, line.end - line.t));
}
