// The podcast window's state: the podcast as the app reports it, the episode
// being written and the one being added. Adding goes on with the window
// closed.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { api } from "./api";
import type { NewPodcastEpisode, PodcastDraft, PodcastView } from "./types";

interface PodcastState {
  open: boolean;
  view: PodcastView | null;
  /** The cover, for an <img>. */
  cover: string | null;
  /** The recording about to become an episode. */
  draft: PodcastDraft | null;
  /** How far the episode being added is, 0…1. */
  adding: number | null;
}

export const usePodcast = create<PodcastState>()(() => ({ open: false, view: null, cover: null, draft: null, adding: null }));

let say: (msg: string) => void = () => undefined;

const fail = (e: unknown) => say(String(e));

/** Show the podcast as it is now. `cover`: that may have changed too. */
export function showPodcast(view: PodcastView, cover = false) {
  usePodcast.setState({ view });
  if (!cover && !!usePodcast.getState().cover === view.show.cover) return;
  const put = (url: string | null) => {
    const old = usePodcast.getState().cover;
    if (old) URL.revokeObjectURL(old);
    usePodcast.setState({ cover: url });
  };
  if (!view.show.cover) return put(null);
  api.podcastCoverImage().then(
    (bytes) => put(URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }))),
    () => put(null),
  );
}

export function openPodcast() {
  usePodcast.setState({ open: true });
  // The folder is the user's: it may have changed since.
  api.podcastGet().then((v) => v && showPodcast(v, true), fail);
}

/** Forms with text that is not saved. */
let unsaved = 0;
let asking = false;

/** A form has text that is not saved. Returns what says it is no longer so. */
export function keepText(): () => void {
  unsaved++;
  return () => void unsaved--;
}

/** Leave the open form: `then` does it, after a question if text would be lost. */
export async function leaveText(then: () => void) {
  if (unsaved) {
    if (asking) return;
    asking = true;
    const sure = await ask("Закрыть без сохранения?", { title: "Подкаст", kind: "warning" }).finally(() => (asking = false));
    if (!sure) return;
  }
  then();
}

/** Make an episode of this recording: the window opens with what is known. */
export async function draftEpisode(path: string) {
  openPodcast();
  try {
    const draft = await api.podcastDraft(path);
    // From the message about a recording another form may be open.
    await leaveText(() => usePodcast.setState({ draft }));
  } catch (e) {
    fail(e);
  }
}

export async function addEpisode(episode: NewPodcastEpisode) {
  if (usePodcast.getState().adding != null) return;
  usePodcast.setState({ adding: 0 });
  try {
    showPodcast(await api.podcastAdd(episode));
    // Unless another recording was taken up meanwhile.
    if (usePodcast.getState().draft?.path === episode.path) usePodcast.setState({ draft: null });
    say(`Выпуск «${episode.title}» добавлен в подкаст`);
  } catch (e) {
    fail(e);
  } finally {
    usePodcast.setState({ adding: null });
  }
}

/** Follow the app; set up once, when the window starts. */
export async function watchPodcast(notify: (msg: string) => void) {
  say = notify;
  await listen<number>("podcast-progress", (e) => usePodcast.setState({ adding: e.payload }));
  await listen<PodcastView>("podcast-changed", (e) => {
    usePodcast.setState({ adding: null });
    showPodcast(e.payload);
  });
}
