// Track links: which tracks the DJ says go well after which. They live in
// library.db; here are the calls with their toasts, the drop of a drag, and
// a count that moves when any link changes.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { fileTitle, linkedText, SELF_LINK, withoutSelf } from "./linkText";
import { useScratch } from "./scratchStore";
import { DECK_NAMES, useStore } from "./store";

/** `epoch` moves on with every change: whoever shows links asks again. */
export const useTrackLinks = create<{ epoch: number }>()(() => ({ epoch: 0 }));

/** Follow changes, whoever made them (this window, a controller, a script). */
export function watchTrackLinks(): () => void {
  const off = listen("track-links", () => useTrackLinks.setState((s) => ({ epoch: s.epoch + 1 })));
  return () => {
    off.then((f) => f());
  };
}

/** The track on a deck that can be linked. A file of the scratch bank is none. */
export function deckTrack(deck: number): string | null {
  return useScratch.getState().banks?.decks[deck]?.pad ? null : (useStore.getState().decks[deck]?.meta?.path ?? null);
}

/** The same, followed. */
export function useDeckTrack(deck: number): string | null {
  const path = useStore((s) => s.decks[deck]?.meta?.path ?? null);
  const sample = useScratch((s) => !!s.banks?.decks[deck]?.pad);
  return sample ? null : path;
}

const notify = (m: unknown) => useStore.getState().notify(String(m));

function titleOf(path: string): string {
  const s = useStore.getState();
  const known = s.decks.find((d) => d.meta?.path === path)?.meta ?? s.library.tracks.find((t) => t.path === path);
  return known?.title || fileTitle(path);
}

/** Each of `to` goes well after `from`. */
export async function linkTracks(from: string, to: string[]): Promise<void> {
  const others = withoutSelf(from, to);
  if (!others.length) return notify(SELF_LINK);
  try {
    const n = await api.trackLink(from, others);
    // Only a single track is named: no need to look up a whole selection.
    notify(linkedText(n, titleOf(from), others.length === 1 ? [titleOf(others[0])] : others));
  } catch (e) {
    notify(e);
  }
}

/** Forget the link of two tracks, whichever way it points. */
export async function unlinkTracks(a: string, b: string): Promise<void> {
  try {
    notify((await api.trackUnlink(a, b)) ? "Связь убрана" : "Связи уже нет");
  } catch (e) {
    notify(e);
  }
}

/** Library tracks let go at `el`: if that is a place that links (a deck's
 * «Связать», the «Дальше» bar), link them to that deck's track. */
export function dropOnLink(el: Element | null | undefined, paths: string[]): boolean {
  const deck = el?.closest("[data-link]")?.getAttribute("data-link");
  if (deck == null) return false;
  const from = deckTrack(Number(deck));
  if (from) linkTracks(from, paths);
  else notify(`На деке ${DECK_NAMES[Number(deck)]} нет трека, с которым связать`);
  return true;
}
