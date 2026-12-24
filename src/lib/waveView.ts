// How the waves are shown on this computer: the common wave, its colours,
// the words over the waves, and the zoom all waves share.
import { create } from "zustand";
import { clampZoom, readWaveView, WAVE_KEYS, type WaveView } from "./rhythm";
import { useStore } from "./store";

export type { RhythmMode } from "./rhythm";

export const useWaveView = create<WaveView>()(() => readWaveView((k) => localStorage.getItem(k)));

function keep(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* no room, or not allowed: it holds until the window closes */
  }
}

export function setWaveView(p: Partial<WaveView>): void {
  useWaveView.setState(p);
  if (p.rhythm !== undefined) keep(WAVE_KEYS.rhythm, p.rhythm ? "1" : "0");
  if (p.mode !== undefined) keep(WAVE_KEYS.mode, p.mode);
  if (p.lyrics !== undefined) keep(WAVE_KEYS.lyrics, p.lyrics ? "1" : "0");
}

let saving = 0;

/** Seconds across a wave, for every wave; kept once the wheel rests. */
export function setZoom(secs: number): void {
  const zoom = clampZoom(secs);
  useStore.setState({ waveZoom: zoom });
  window.clearTimeout(saving);
  saving = window.setTimeout(() => keep(WAVE_KEYS.zoom, zoom.toFixed(3)), 300);
}

/** The wheel over a wave: down shows more seconds. */
export function wheelZoom(deltaY: number): void {
  if (deltaY) setZoom(useStore.getState().waveZoom * (deltaY > 0 ? 1.12 : 1 / 1.12));
}

let restored = false;

/** The zoom of last time; once. */
export function restoreZoom(): void {
  if (restored) return;
  restored = true;
  try {
    const kept = localStorage.getItem(WAVE_KEYS.zoom);
    if (kept != null) useStore.setState({ waveZoom: clampZoom(Number(kept)) });
  } catch {
    /* the usual zoom */
  }
}
