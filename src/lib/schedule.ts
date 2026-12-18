// The event scheduler, as the app reports it: kept here for the top bar
// button and the window.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { ScheduleView } from "./types";

export const useSchedule = create<{ view: ScheduleView | null; open: boolean }>()(() => ({ view: null, open: false }));

/** Follow the schedule; set up once, when the window starts. */
export async function watchSchedule(notify: (msg: string) => void) {
  let heard = false;
  await listen<ScheduleView>("schedule", (e) => {
    heard = true;
    useSchedule.setState({ view: e.payload });
  });
  await listen<string>("schedule-fired", (e) => notify(`Расписание: «${e.payload}»`));
  await listen<string>("schedule-problem", (e) => notify(e.payload));
  api.scheduleGet().then((view) => {
    if (!heard) useSchedule.setState({ view });
  }, console.warn);
}
