// Downloads of catalogue tracks (yt-dlp, run by the app): their progress,
// kept here so it goes on while the picks panel is closed.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { DownloadEvent, WebTrack } from "./types";

export interface Download extends DownloadEvent {
  /** "Artist — Title". */
  label: string;
}

export const useDownloads = create<{ jobs: Record<string, Download> }>()(() => ({ jobs: {} }));

function put(d: Download) {
  useDownloads.setState((s) => ({ jobs: { ...s.jobs, [d.id]: d } }));
}

export function songLabel(t: { artist: string; title: string }): string {
  return t.artist ? `${t.artist} — ${t.title}` : t.title;
}

/** Start downloading a catalogue track. */
export async function download(t: WebTrack, notify: (msg: string) => void) {
  const id = String(t.id);
  const d: Download = { id, state: "running", progress: 0, path: null, message: null, label: songLabel(t) };
  put(d);
  try {
    await api.downloadTrack(id, t.artist, t.title);
  } catch (e) {
    put({ ...d, state: "error", message: String(e) });
    notify(String(e));
  }
}

/** Follow downloads; set up once, when the window starts. */
export function watchDownloads(notify: (msg: string) => void) {
  return listen<DownloadEvent>("download-progress", (e) => {
    const ev = e.payload;
    const label = useDownloads.getState().jobs[ev.id]?.label ?? "";
    put({ ...ev, label });
    if (ev.state === "done") notify(`Скачано и добавлено в библиотеку: ${label}`);
    else if (ev.state === "error") notify(`Не скачалось «${label}»: ${ev.message ?? "ошибка"}`);
  });
}
