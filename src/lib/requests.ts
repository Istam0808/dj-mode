// What the guests ask for from their phones, as the app reports it: kept
// here for the sidebar and the panel.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { requestsFlow } from "./requestsFlow";
import type { RequestsView } from "./types";

export const useRequests = create<{ view: RequestsView | null }>()(() => ({ view: null }));

let say: (msg: string) => void = () => undefined;

const flow = requestsFlow({
  view: () => useRequests.getState().view,
  show: (view) => useRequests.setState({ view }),
  get: () => api.requestsGet(),
  set: (settings) => api.requestsSet(settings),
  say: (msg) => say(msg),
});

/** Asked for again while a code is on the screen: the network may change. */
export const refreshRequests = flow.refresh;

/** Change some settings: shown at once. */
export const setRequests = flow.change;

/** Follow the app; set up once, when the window starts. */
export async function watchRequests(notify: (msg: string) => void) {
  say = notify;
  await listen<RequestsView>("requests", (e) => flow.heard(e.payload));
  void flow.refresh();
}
