// Links between tracks ("after X, Y goes well") in words, and what a list
// of picked tracks means for them. Pure, so it is tested without the app.
import { plural } from "./format.ts";
import type { LinkKind, TrackLinks } from "./types.ts";

export const SELF_LINK = "Нельзя связать трек с самим собой";

/** The toast after linking `to` after `from` (titles), `n` links being new. */
export function linkedText(n: number, from: string, to: string[]): string {
  if (n <= 0) return "Уже связаны";
  if (to.length === 1) return `Связано: «${from}» → «${to[0]}»`;
  return `Связано треков: ${n}`;
}

/** What can be linked after `from`: each track once, never itself. */
export function withoutSelf(from: string, to: string[]): string[] {
  return [...new Set(to)].filter((p) => p !== from);
}

/** How `path` is linked to the track the links are of. */
export function linkKind(links: TrackLinks | null, path: string): LinkKind | null {
  if (links?.direct.some((t) => t.path === path)) return "direct";
  return links?.backward.some((t) => t.path === path) ? "backward" : null;
}

/** "3 раза": how often a track played near another. */
export const timesLabel = (n: number) => `${n} ${plural(n, "раз", "раза", "раз")}`;

/** What to call a file nothing else is known of. */
export function fileTitle(path: string): string {
  const file = path.split(/[\\/]/).pop() ?? path;
  return file.replace(/\.[^.]+$/, "") || file;
}
