// The timed words of the tracks on the decks, for the waves: the same text
// the video window shows (censored if that is on), read once per text.
import { useVideo } from "../video/feed";
import type { LrcLine } from "../video/lrc";
import { songLines, type Label } from "./waveDraw";

export interface DeckLyrics {
  lines: LrcLine[];
  /** Lines cut to the room they have (drawLyrics). */
  fits: Map<string, Label>;
}

const read: Record<number, DeckLyrics & { text: string }> = {};

/** The words of the track on a deck: none (null), or without times (no
 * lines). */
export function lyricsOf(deck: number, trackId: number): DeckLyrics | null {
  const media = useVideo.getState().media[deck];
  if (!media?.lyrics || media.trackId !== trackId) return null;
  const had = read[deck];
  if (had?.text === media.lyrics) return had;
  read[deck] = { text: media.lyrics, lines: songLines(media.lyrics), fits: new Map() };
  return read[deck];
}
