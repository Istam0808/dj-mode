// Downloads (yt-dlp, run by the app): catalogue tracks and pasted links,
// their progress, kept here so it goes on while the panels are closed.
// (Not store.ts: the store imports this.)
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { linkId, shortUrl } from "./links";
import type { DownloadEvent, WebTrack } from "./types";

const LETTERS = ["A", "B", "C", "D"];

/** Where a finished download goes: a deck, any empty deck, the library. */
export type Target = number | "free" | null;

export interface Download extends Omit<DownloadEvent, "label"> {
  /** "Artist — Title" (a link's address until the site says). */
  label: string;
  target: Target;
  kind: "link" | "track";
}

export const useDownloads = create<{ jobs: Record<string, Download> }>()(() => ({ jobs: {} }));

function put(d: Download) {
  useDownloads.setState((s) => ({ jobs: { ...s.jobs, [d.id]: d } }));
}

export function songLabel(t: { artist: string; title: string }): string {
  return t.artist ? `${t.artist} — ${t.title}` : t.title;
}

function start(id: string, label: string, kind: Download["kind"], target: Target): Download {
  const deck = typeof target === "number" ? target : null;
  const d: Download = { id, state: "running", progress: 0, path: null, message: null, label, deck, phase: "meta", target, kind };
  put(d);
  return d;
}

/** Start downloading a catalogue track. */
export async function download(t: WebTrack, notify: (msg: string) => void, target: Target = null) {
  const id = String(t.id);
  const d = start(id, songLabel(t), "track", target);
  try {
    await api.downloadTrack(id, t.artist, t.title, t.album || null, t.duration || null, typeof target === "number" ? target : null, target === "free");
  } catch (e) {
    put({ ...d, state: "error", message: String(e) });
    notify(String(e));
  }
}

/** Start downloading the track at a link. */
export async function downloadLink(url: string, target: Target, notify: (msg: string) => void) {
  const id = linkId();
  const d = start(id, shortUrl(url), "link", target);
  try {
    await api.downloadUrl(id, url, typeof target === "number" ? target : null, target === "free");
  } catch (e) {
    put({ ...d, state: "error", message: String(e) });
    notify(String(e));
  }
}

/** Forget finished downloads (running ones stay). */
export function clearDownloads() {
  useDownloads.setState((s) => ({ jobs: Object.fromEntries(Object.entries(s.jobs).filter(([, j]) => j.state === "running")) }));
}

/** What a download's end says. */
export function doneText(ev: Pick<DownloadEvent, "state" | "deck" | "message">, label: string): string | null {
  if (ev.state === "done") {
    if (ev.deck != null) return `Готово: ${label} → дека ${LETTERS[ev.deck]}${ev.message ? ` (${ev.message})` : ""}`;
    return `Скачано в библиотеку: ${label}${ev.message ? ` — ${ev.message}` : ""}`;
  }
  if (ev.state === "error") return `Не скачалось «${label}»: ${ev.message ?? "ошибка"}`;
  return null;
}

/** Follow downloads; set up once, when the window starts. */
export function watchDownloads(notify: (msg: string) => void) {
  return listen<DownloadEvent>("download-progress", (e) => {
    const ev = e.payload;
    if (ev.state === "cancelled") {
      // Stopped by hand: nothing to keep.
      useDownloads.setState((s) => ({ jobs: Object.fromEntries(Object.entries(s.jobs).filter(([id]) => id !== ev.id)) }));
      return;
    }
    const was = useDownloads.getState().jobs[ev.id];
    const label = ev.label ?? was?.label ?? "";
    const target = was?.target ?? ev.deck;
    put({ ...ev, label, target, kind: was?.kind ?? (ev.id.startsWith("link-") ? "link" : "track"), deck: ev.state === "running" ? (ev.deck ?? was?.deck ?? null) : ev.deck });
    const text = doneText(ev, label);
    if (text) notify(text);
  });
}
