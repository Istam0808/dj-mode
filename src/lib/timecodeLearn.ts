// Timecode vinyl beside its settings window: a record goes on being learned
// while the window is closed, and what came of it is kept here for the window
// and for the deck's badge.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { DECK_NAMES, useStore } from "./store";
import { learnWith, recordSwitch, type Learning } from "./timecodeInfo";
import type { TimecodeDeck } from "./types";

/** `note`: what the last thing done came to, shown in the settings. */
export const useTimecode = create<{ learning: Learning | null; note: { text: string; bad: boolean } | null }>()(() => ({ learning: null, note: null }));

export const deckName = (deck: number) => `Дека ${DECK_NAMES[deck]}`;

/** Another record on a deck. (Here, so that closing the window forgets nothing.) */
export const switchRecord = recordSwitch();

/** What changed on one turntable; the others stay as they are now. */
export function patchTimecode(deck: number, patch: Partial<TimecodeDeck>) {
  useStore.setState((s) => ({ timecodeDecks: s.timecodeDecks.map((d, i) => (i === deck ? { ...d, ...patch } : d)) }));
}

/** Learn the record on a deck; one at a time. */
export async function learnRecord(deck: number) {
  if (useTimecode.getState().learning) return;
  useTimecode.setState({ note: null });
  const side = {
    learn: api.timecodeLearn,
    hear: (on: (l: Learning) => void) => listen<Learning>("timecode-learn", (e) => on(e.payload)),
    show: (learning: Learning | null) => useTimecode.setState({ learning }),
    learned: patchTimecode,
    tell(text: string, bad: boolean) {
      useTimecode.setState({ note: { text, bad } });
      const { settingsOpen, notify } = useStore.getState();
      // (The reasons are long: with a button there is time to read them.)
      if (!settingsOpen) notify(text, bad ? { label: "Настройки", run: () => useStore.setState({ settingsOpen: true }) } : undefined);
    },
  };
  await learnWith(side, deck, deckName(deck));
}
