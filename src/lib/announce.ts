// Announcements, as the app reports them: kept here for the top bar button
// and the window. What was typed stays when the window is closed.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { ToastAction } from "./store";
import type { AnnounceSettings, AnnounceView, Voice } from "./types";

interface AnnounceState {
  view: AnnounceView | null;
  /** The system's voices; null: not known yet. */
  voices: Voice[] | null;
  /** Why there are none. */
  noVoices: string | null;
  open: boolean;
  text: string;
  /** The last refusal: too long for a toast, so the window shows it until the
   * next try, or until it is closed. */
  problem: string | null;
}

export const useAnnounce = create<AnnounceState>()(() => ({ view: null, voices: null, noVoices: null, open: false, text: "", problem: null }));

const put = (settings: AnnounceSettings) => useAnnounce.setState((s) => (s.view ? { view: { ...s.view, settings } } : s));

/** Sliders send as they move: not more often than this, ms. */
const PAUSE = 100;
let timer = 0;
/** Changes the app has not answered yet: until it has, what it says of the
 * settings is older than what is shown. */
let out = 0;
let last: Promise<unknown> = Promise.resolve();
let say: (msg: string, action?: ToastAction) => void = () => undefined;

function send() {
  window.clearTimeout(timer);
  timer = 0;
  const view = useAnnounce.getState().view;
  if (!view) return;
  out++;
  last = api
    .announceSet(view.settings)
    .then(
      (kept) => out === 1 && !timer && put(kept),
      (e) => say(String(e)),
    )
    .finally(() => out--);
}

/** Change some settings: shown at once, sent to the app soon. */
export function setAnnounce(change: Partial<AnnounceSettings>) {
  const view = useAnnounce.getState().view;
  if (!view) return;
  put({ ...view.settings, ...change });
  timer ||= window.setTimeout(send, PAUSE);
}

/** The app knows all that was changed: before it makes a voice. */
async function sentAnnounce() {
  if (timer) send();
  await last;
}

/** Say a phrase or put it on a pad. A voice may take many seconds to be made
 * and refused after all: by then the window may be closed, and a toast tells. */
export async function tryAnnounce(act: () => Promise<unknown>) {
  useAnnounce.setState({ problem: null });
  try {
    await sentAnnounce();
    await act();
  } catch (e) {
    useAnnounce.setState({ problem: String(e) });
    if (!useAnnounce.getState().open) say(String(e), { label: "Открыть анонс", run: openAnnounce });
  }
}

export const closeAnnounce = () => useAnnounce.setState({ open: false, problem: null });

export function openAnnounce() {
  useAnnounce.setState({ open: true });
  // The outputs and the system's voices may have changed since.
  api.announceGet().then((view) => !out && !timer && useAnnounce.setState({ view }), (e) => say(String(e)));
  api.announceVoices().then(
    (voices) => useAnnounce.setState({ voices, noVoices: null }),
    (e) => useAnnounce.setState({ voices: [], noVoices: String(e) }),
  );
}

/** Follow the app; set up once, when the window starts. */
export async function watchAnnounce(notify: (msg: string, action?: ToastAction) => void) {
  say = notify;
  await listen<AnnounceSettings>("announce-settings", (e) => {
    if (!out && !timer) put(e.payload);
  });
  await listen<{ busy: boolean }>("announce-state", (e) => {
    useAnnounce.setState((s) => (s.view ? { view: { ...s.view, busy: e.payload.busy } } : s));
  });
  api.announceGet().then((view) => useAnnounce.setState({ view }), console.warn);
}
