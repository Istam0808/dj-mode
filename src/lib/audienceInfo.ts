// What announcements and guests' requests need worked out: the voices by
// language, the song a guest may have meant, the code guests scan. No Tauri
// here: tested with node.
import { renderSVG } from "uqr";
import { hasWords, searchWords, trackText } from "./search.ts";
import type { LibraryTrack, RequestItem, Voice } from "./types.ts";

/** As many phrases as `announce N` can name. */
export const MAX_PHRASES = 20;
/** The longest phrase, in characters. */
export const MAX_TEXT = 300;

/** A name of a language or a country, or its code when there is none. */
function named(type: "language" | "region", code: string): string {
  try {
    const name = new Intl.DisplayNames(["ru"], { type }).of(code) ?? code;
    return name.charAt(0).toUpperCase() + name.slice(1);
  } catch {
    return code;
  }
}

export interface VoiceGroup {
  lang: string;
  label: string;
  voices: { id: string; label: string }[];
}

/** The voices by language: Russian first, the others by name. The same name
 * may speak for several countries: then the country is told too. */
export function voiceGroups(voices: Voice[]): VoiceGroup[] {
  const by = new Map<string, Voice[]>();
  for (const v of voices) {
    const lang = v.lang.split(/[-_]/)[0].toLowerCase();
    by.set(lang, [...(by.get(lang) ?? []), v]);
  }
  const groups = [...by].map(([lang, list]) => {
    const region = (v: Voice) => v.lang.split(/[-_]/)[1] ?? "";
    const several = new Set(list.map(region)).size > 1;
    return {
      lang,
      label: lang ? named("language", lang) : "Другие",
      voices: list
        .map((v) => ({ id: v.id, label: several && region(v) ? `${v.name} · ${named("region", region(v).toUpperCase())}` : v.name }))
        .sort((a, b) => a.label.localeCompare(b.label, "ru")),
    };
  });
  return groups.sort((a, b) => Number(b.lang === "ru") - Number(a.lang === "ru") || a.label.localeCompare(b.label, "ru"));
}

/** Words alone, each between spaces: how a title is compared with what a
 * guest typed. */
function plain(s: string): string {
  const words = s
    .normalize("NFKC")
    .toLowerCase()
    .replaceAll("ё", "е")
    .replace(/['’`]/g, "")
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
  return words ? ` ${words} ` : " ";
}

/** Without "(Original Mix)" and the like, unless that is all there is. */
const bare = (title: string) => {
  const rest = plain(title.replace(/\([^)]*\)|\[[^\]]*\]/g, " "));
  return rest === " " ? plain(title) : rest;
};

/**
 * Finds the library's track for a guest's words, or null. Every word typed
 * is in the artist and title (or begins a word there); or the words around
 * them are more than that: "поставьте … пожалуйста". A title of one word is
 * not enough by itself then.
 */
export function songFinder(tracks: LibraryTrack[]): (song: string) => LibraryTrack | null {
  const index = tracks.map((t) => ({ t, artist: plain(t.artist), title: bare(t.title), all: plain(`${t.artist} ${t.title}`) }));
  const known = new Map<string, LibraryTrack | null>();
  const find = (q: string): LibraryTrack | null => {
    const words = q.trim().split(" ").filter(Boolean);
    if (words.join("").length < 2) return null;
    let best: LibraryTrack | null = null;
    let most = 0;
    for (const { t, artist, title, all } of index) {
      let score = 0;
      if (words.every((w) => all.includes(` ${w}`))) score = 2 + q.length / Math.max(q.length, all.length);
      else if (title !== " " && q.includes(title)) {
        if (artist !== " " && q.includes(artist)) score = 1 + Math.min(1, (artist.length + title.length) / (q.length + 2));
        else if (title.trim().includes(" ")) score = title.length / q.length;
      }
      if (score > most) [best, most] = [t, score];
    }
    return best;
  };
  return (song) => {
    const q = plain(song);
    if (!known.has(q)) known.set(q, find(q));
    return known.get(q)!;
  };
}

/** What a guest typed, for the library's search box: there every word must
 * be found, and a dash is one. */
export const searchText = (song: string): string => song.replace(/[^\p{L}\p{M}\p{N}]+/gu, " ").trim();

/** "Аврора — Полуночный экспресс" */
export const songLabel = (t: Pick<LibraryTrack, "artist" | "title">): string => (t.artist ? `${t.artist} — ${t.title}` : t.title);

/** What to put into the search box for a request. The guest's own words show
 * every version of the song; where the box would not find it by them ("поставьте
 * … пожалуйста"), the words of the `track` that was meant. */
export function requestSearch(song: string, track: LibraryTrack | null): string {
  const typed = searchText(song);
  return track && !hasWords(trackText(track), searchWords(typed)) ? searchText(songLabel(track)) : typed;
}

/** Who asked, for the list. */
export const guestName = (r: Pick<RequestItem, "name">): string => r.name || "Без имени";

/** The page's address as a code for a phone's camera: dark on white in every
 * theme. */
export const qrCode = (link: string): string => renderSVG(link, { ecc: "M", pixelSize: 6, whiteColor: "#ffffff", blackColor: "#0b0d12" });
