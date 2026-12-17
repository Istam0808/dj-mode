// The karaoke queue's helpers: pure functions, tested with `npm test`.
import type { LibraryTrack } from "./types.ts";

/** How many songs the search offers. */
const FOUND = 8;

/** Title and artist of a file: from the library, else from its name. */
export function songOf(path: string, byPath: Map<string, LibraryTrack>): { title: string; artist: string } {
  const t = byPath.get(path);
  if (t) return { title: t.title, artist: t.artist };
  const name = path.split(/[\\/]/).pop() ?? path;
  return { title: name.replace(/\.[^.]+$/, ""), artist: "" };
}

/** Songs for the search box: every word somewhere in title, artist or
 * album; karaoke archives (ZIP) first. */
export function findSongs(tracks: LibraryTrack[], query: string, max = FOUND): LibraryTrack[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const zip = (t: LibraryTrack) => (/\.zip$/i.test(t.path) ? 0 : 1);
  return tracks
    .filter((t) => {
      const hay = `${t.title} ${t.artist} ${t.album}`.toLowerCase();
      return words.every((w) => hay.includes(w));
    })
    .sort((a, b) => zip(a) - zip(b) || a.artist.localeCompare(b.artist) || a.title.localeCompare(b.title))
    .slice(0, max);
}

/** A key shift as the queue shows it: +2, −1, 0. */
export const keyLabel = (k: number) => (k > 0 ? `+${k}` : k < 0 ? `−${-k}` : "0");
