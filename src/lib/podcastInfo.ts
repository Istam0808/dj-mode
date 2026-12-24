// The podcast in words and numbers, and what the picture picked for a cover
// becomes. Without Tauri: tested by node.
import { formatBytes, formatDuration, plural } from "./format.ts";
import type { PodcastEpisode, PodcastShow, PodcastTrack } from "./types";

/** The sides a cover may have (what directories take; the app checks it too). */
export const COVER_MIN = 1400;
export const COVER_MAX = 3000;
/** Bytes of an episode's description that reach the feed. */
const MAX_DESCRIPTION = 4000;

export interface CoverCrop {
  /** The square of the picture that is taken. */
  x: number;
  y: number;
  side: number;
  /** The side of the cover made from it. */
  size: number;
  /** The picture had to be blown up. */
  small: boolean;
}

/** The middle of a picture as a cover; null if it is no picture at all. */
export function coverCrop(width: number, height: number): CoverCrop | null {
  const side = Math.min(width, height);
  if (!(side >= 1)) return null;
  return {
    x: Math.floor((width - side) / 2),
    y: Math.floor((height - side) / 2),
    side,
    size: Math.round(Math.max(COVER_MIN, Math.min(COVER_MAX, side))),
    small: side < COVER_MIN,
  };
}

const LANGUAGES: [string, string][] = [
  ["ru", "русский"],
  ["uk", "украинский"],
  ["be", "белорусский"],
  ["kk", "казахский"],
  ["uz", "узбекский"],
  ["en", "английский"],
  ["de", "немецкий"],
  ["fr", "французский"],
  ["es", "испанский"],
  ["it", "итальянский"],
  ["pt", "португальский"],
  ["pl", "польский"],
  ["tr", "турецкий"],
  ["zh", "китайский"],
  ["ja", "японский"],
];

/** What to choose from; a language set in the file by hand is among them. */
export function languages(current: string): [string, string][] {
  return !current || LANGUAGES.some(([code]) => code === current) ? LANGUAGES : [[current, current], ...LANGUAGES];
}

/** (What to add: the sentence is the same for one thing and for several.) */
const NEEDS: Record<string, string> = { title: "название", cover: "обложку", address: "адрес папки в интернете" };

/** What feed.xml waits for. */
export function missingText(missing: string[]): string {
  if (!missing.length) return "";
  if (missing.length === 1 && missing[0] === "address") return "Укажите адрес папки в интернете — без него feed.xml не собрать";
  return `Для feed.xml ещё нужно добавить: ${missing.map((m) => NEEDS[m] ?? m).join(", ")}`;
}

/** What is written about the podcast is the same. The cover is no text: it
 * changes at once, by itself. */
export function sameShow(a: PodcastShow, b: PodcastShow): boolean {
  return a.title === b.title && a.author === b.author && a.description === b.description && a.language === b.language && a.address === b.address && a.explicit === b.explicit;
}

/** "24 декабря 2026 г. · 1:02:03 · 87 МБ · 12 треков". */
export function episodeLine(e: PodcastEpisode, timeZone?: string): string {
  const day = new Date(e.date).toLocaleDateString("ru-RU", { day: "numeric", month: "long", year: "numeric", timeZone });
  const n = e.tracklist ? e.tracks.length : 0;
  return [day, formatDuration(e.secs), e.bytes ? formatBytes(e.bytes) : "", n ? `${n} ${plural(n, "трек", "трека", "треков")}` : ""].filter(Boolean).join(" · ");
}

/** "0:03:05 Ann — One", as it stands in the description. */
export function trackLine(t: PodcastTrack): string {
  const s = Math.max(0, Math.floor(t.secs));
  const two = (n: number) => String(n).padStart(2, "0");
  return `${Math.floor(s / 3600)}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)} ${[t.artist, t.title].filter(Boolean).join(" — ")}`.trim();
}

/** The description with the tracks is longer than what the feed takes: its
 * end stays out. */
export function tooLong(description: string, tracks: PodcastTrack[]): boolean {
  const parts = [description.trim(), tracks.map(trackLine).join("\n")].filter(Boolean);
  return new TextEncoder().encode(parts.join("\n\n")).length > MAX_DESCRIPTION;
}

/** A whole number from 1 for an episode; null if it is none. */
export function episodeNumber(text: string): number | null {
  const n = Number(text.trim());
  return /^\d{1,6}$/.test(text.trim()) && n >= 1 ? n : null;
}

/** A file in a folder, joined the way the folder itself is written. */
export function inFolder(folder: string, file: string): string {
  const sep = folder.includes("\\") ? "\\" : "/";
  return folder.endsWith(sep) ? folder + file : folder + sep + file;
}
