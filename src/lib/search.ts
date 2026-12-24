// How the library is searched: words in any order, each of them somewhere in
// what is known of a track. No Tauri here: tested with node.
import type { LibraryTrack } from "./types.ts";

/** Letters as they are compared. Few people type the dots of ё, and a tag
 * written on a Mac may have ё or й as two characters. */
const fold = (s: string): string => s.normalize("NFC").toLowerCase().replaceAll("ё", "е");

/** What was typed, word by word. */
export const searchWords = (typed: string): string[] => fold(typed).split(/\s+/).filter(Boolean);

/** Every one of `words` (from `searchWords`) is somewhere in the text. */
export function hasWords(text: string, words: string[]): boolean {
  const hay = fold(text);
  return words.every((w) => hay.includes(w));
}

/** What the library's search box looks through. */
export const trackText = (t: LibraryTrack): string => `${t.title} ${t.artist} ${t.album} ${t.genre} ${t.camelot ?? ""} ${t.key ?? ""}`;
