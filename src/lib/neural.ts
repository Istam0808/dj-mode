// The optional model as the app reports it: kept here for the settings, the
// decks and the track menu; a download goes on while the settings are closed.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { newsOf, type News } from "./neuralInfo";
import type { NeuralStatus } from "./types";

export const useNeural = create<{ status: NeuralStatus | null }>()(() => ({ status: null }));

/** Follow the model; set up once, when the window starts. */
export async function watchNeural(notify: (news: News) => void, stemsOff: () => boolean) {
  let heard = false;
  await listen<NeuralStatus>("neural-status", (e) => {
    heard = true;
    const news = newsOf(useNeural.getState().status, e.payload, stemsOff());
    useNeural.setState({ status: e.payload });
    news.forEach(notify);
  });
  api.neuralGet().then((status) => {
    if (!heard) useNeural.setState({ status });
  }, console.warn);
}
