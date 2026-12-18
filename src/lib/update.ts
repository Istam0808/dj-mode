// Updates from GitHub, as the app reports them: kept here for the banner
// and the settings.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { UpdateStatus } from "./types";

export const useUpdate = create<{ status: UpdateStatus | null; hidden: boolean }>()(() => ({ status: null, hidden: false }));

/** Follow the updater; set up once, when the window starts. */
export async function watchUpdates() {
  let heard = false;
  await listen<UpdateStatus>("update-status", (e) => {
    heard = true;
    // A newer version found again shows the banner again.
    useUpdate.setState((s) => ({ status: e.payload, hidden: s.hidden && s.status?.version === e.payload.version }));
  });
  api.updateGet().then((status) => {
    if (!heard) useUpdate.setState({ status });
  }, console.warn);
}
