// What a repeated "deck-media" means for a deck that shows the track already,
// and what to say of a film that does not open.
import type { DeckMedia } from "../lib/types.ts";
import { parseLrc, type LrcLine } from "./lrc.ts";

export type MediaStep =
  /** Another track, or another picture for it: open its film anew. */
  | { kind: "open" }
  /** The same film goes on; what is new around it. */
  | { kind: "update"; lyrics: boolean; cover: boolean; title: boolean; singer: boolean };

/** New words, a new singer or a found cover must not start the film over. */
export function mediaStep(was: DeckMedia, now: DeckMedia): MediaStep {
  if (was.trackId !== now.trackId || was.path !== now.path || was.video !== now.video || was.cdg !== now.cdg) return { kind: "open" };
  return {
    kind: "update",
    lyrics: was.lyrics !== now.lyrics,
    cover: was.cover !== now.cover,
    title: was.title !== now.title || was.artist !== now.artist || was.singer !== now.singer,
    // Somebody (else) sings now: worth showing the title again.
    singer: !!now.singer && was.singer !== now.singer,
  };
}

/** The singer's screen takes up news of the song it shows; false: it is
 * another song. `lines` stay the same array while the words do. */
export function takeNews(song: { media: DeckMedia; lines: LrcLine[] }, now: DeckMedia): boolean {
  const step = mediaStep(song.media, now);
  if (step.kind === "open") return false;
  song.media = now;
  if (step.lyrics) song.lines = now.lyrics ? parseLrc(now.lyrics) : [];
  return true;
}

/** Why there is no picture; `code` is the number of the <video> error. */
export function filmFailure(deck: number, path: string, name: string, code: number | undefined, mac: boolean): string {
  // WebKit knows WebM but not Matroska; the engine plays the sound of both.
  if (mac && /\.mkv$/i.test(path)) return `Дека ${"ABCD"[deck]}: macOS не показывает картинку из MKV — играет только звук. Сохраните ролик в MP4 или WebM`;
  return `деке ${"ABCD"[deck]}: видео не открылось${code === 4 ? " (кодек не поддерживается системой)" : code ? ` (ошибка ${code})` : ""} — ${name}`;
}
