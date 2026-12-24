/** Loop roll pad sizes, in beats. */
export const ROLL_SIZES = [1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, 2, 4, 8];

/** "1/8", "2" … */
export function beatsLabel(b: number): string {
  if (b >= 1) return String(Math.round(b * 100) / 100);
  const d = 1 / b;
  return Number.isInteger(Math.round(d * 1000) / 1000) ? `1/${Math.round(d)}` : String(Math.round(b * 1000) / 1000);
}

/** Local date and time for a recording's file name: 2026-12-16 21-30. */
export function fileStamp(d = new Date()) {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}-${p(d.getMinutes())}`;
}

/** The clock in the top bar: as the system shows time, or 24 or 12 hours
 * whatever the system does. */
export function formatClock(d: Date, mode: "system" | "24" | "12"): string {
  // "h23", not `hour12: false`: that one says 24:05 after midnight in places.
  const cycle = mode === "24" ? { hourCycle: "h23" as const } : mode === "12" ? { hourCycle: "h12" as const } : {};
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", ...cycle });
}

export function formatTime(secs: number, tenths = false): string {
  if (!Number.isFinite(secs) || secs < 0) secs = 0;
  const m = Math.floor(secs / 60);
  const s = Math.floor(secs % 60);
  const base = `${m}:${s.toString().padStart(2, "0")}`;
  return tenths ? `${base}.${Math.floor((secs * 10) % 10)}` : base;
}

export function formatBpm(bpm: number | null | undefined): string {
  if (bpm == null || !Number.isFinite(bpm)) return "—";
  return bpm.toFixed(bpm >= 100 ? 1 : 2);
}

export function formatPitch(tempo: number): string {
  const p = tempo * 100;
  const sign = p > 0.005 ? "+" : p < -0.005 ? "−" : "±";
  return `${sign}${Math.abs(p).toFixed(2)}%`;
}

export function folderName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** Parse a Camelot code like "8A" into [number, letter]. */
function camelot(code: string | null | undefined): [number, string] | null {
  const m = code?.match(/^(\d{1,2})([AB])$/i);
  return m ? [Number(m[1]), m[2].toUpperCase()] : null;
}

/** Harmonic match on the Camelot wheel: same, ±1, or relative major/minor. */
export function keysCompatible(a: string | null | undefined, b: string | null | undefined): boolean {
  const x = camelot(a);
  const y = camelot(b);
  if (!x || !y) return false;
  if (x[0] === y[0]) return true;
  if (x[1] !== y[1]) return false;
  const d = Math.abs(x[0] - y[0]);
  return d === 1 || d === 11;
}

// ------------------------------------------------------------------ keys --

const PITCH_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/** Pitch class (0 = C) of a Camelot key's relative major, and its mode. */
function camelotRoot(code: string | null | undefined): { major: number; minor: boolean } | null {
  const c = camelot(code);
  if (!c || c[0] < 1 || c[0] > 12) return null;
  return { major: ((((c[0] - 8) * 7) % 12) + 12) % 12, minor: c[1] === "A" };
}

/** How many semitones a deck moves the pitch: the key shift plus, without
 * key lock, the pitch change that comes with the tempo. */
export function pitchSemitones(d: { tempo: number; keyLock: boolean; keyShift: number } | null | undefined): number {
  if (!d) return 0;
  return d.keyShift + (d.keyLock ? 0 : 12 * Math.log2(Math.max(0.01, 1 + d.tempo)));
}

/** The key you hear after moving the pitch by `semitones` (to the nearest key). */
export function shiftedKey(code: string | null | undefined, semitones: number): { camelot: string; name: string } | null {
  const k = camelotRoot(code);
  if (!k) return null;
  const major = (((k.major + Math.round(semitones)) % 12) + 12) % 12;
  const num = ((((major * 7) % 12) + 7) % 12) + 1;
  const root = k.minor ? (major + 9) % 12 : major;
  return { camelot: `${num}${k.minor ? "A" : "B"}`, name: PITCH_NAMES[root] + (k.minor ? "m" : "") };
}

/** Key shift that puts a deck in the same Camelot key as the target deck
 * (the relative major/minor counts as the same key). */
export function keyMatchShift(
  own: string | null | undefined,
  ownDeck: { tempo: number; keyLock: boolean },
  target: string | null | undefined,
  targetDeck: { tempo: number; keyLock: boolean; keyShift: number },
): number | null {
  const a = camelotRoot(own);
  const b = camelotRoot(target);
  if (!a || !b) return null;
  const want = b.major + pitchSemitones(targetDeck);
  const have = a.major + pitchSemitones({ ...ownDeck, keyShift: 0 });
  const d = want - have;
  return Math.round((d - 12 * Math.round(d / 12)) * 100) / 100;
}

export function formatShift(semitones: number): string {
  if (Math.abs(semitones) < 0.005) return "0";
  const v = Math.abs(semitones);
  const text = Math.abs(v - Math.round(v)) < 0.005 ? String(Math.round(v)) : v.toFixed(1);
  return (semitones > 0 ? "+" : "−") + text;
}

/** 1:02:03 or 2:03. */
export function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const h = Math.floor(s / 3600);
  const mm = String(Math.floor(s / 60) % 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${mm.padStart(2, "0")}:${ss}` : `${mm}:${ss}`;
}

export function formatBytes(b: number): string {
  if (b >= 1e9) return `${(b / 1e9).toFixed(2)} ГБ`;
  if (b >= 1e6) return `${Math.round(b / 1e6)} МБ`;
  return `${Math.round(b / 1e3)} КБ`;
}

/** A point in a track to the millisecond: "1:23.456". */
export function formatPoint(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) secs = 0;
  const ms = Math.round(secs * 1000);
  const m = Math.floor(ms / 60000);
  const s = Math.floor((ms % 60000) / 1000);
  return `${m}:${String(s).padStart(2, "0")}.${String(ms % 1000).padStart(3, "0")}`;
}

/** Seconds from "1:23.456", "1:23", "83.4" or "83,4"; null if not a time. */
export function parseTime(text: string): number | null {
  const t = text.trim().replace(",", ".");
  const m = /^(?:(\d+):)?(\d+(?:\.\d*)?)$/.exec(t);
  if (!m) return null;
  const secs = Number(m[2]);
  if (m[1] != null && secs >= 60) return null;
  return (m[1] ? Number(m[1]) * 60 : 0) + secs;
}

/** Russian plural: plural(2, "трек", "трека", "треков") → "трека". */
export function plural(n: number, one: string, few: string, many: string): string {
  const m10 = n % 10;
  const m100 = n % 100;
  if (m10 === 1 && m100 !== 11) return one;
  if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return few;
  return many;
}

/** "1 трек", "3 трека", "12 треков". */
export const tracksLabel = (n: number) => `${n} ${plural(n, "трек", "трека", "треков")}`;
