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
