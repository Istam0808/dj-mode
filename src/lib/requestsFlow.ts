// The order of things about the guests' requests: what is shown when a change
// and an answer to something older cross, and when a request counts as read.
// No Tauri here: tested with node.
import type { RequestItem, RequestSettings, RequestsView } from "./types.ts";

/** What stands on either side: the window and the app. */
export interface Ends {
  view(): RequestsView | null;
  show(view: RequestsView): void;
  get(): Promise<RequestsView>;
  set(settings: RequestSettings): Promise<RequestsView>;
  say(msg: string): void;
}

export function requestsFlow(ends: Ends) {
  /** Changes the app has not answered yet: until it has, what it says of the
   * settings is older than what is shown. */
  let out = 0;
  /** Moves on with all the app tells: an answer asked for before is old. */
  let turn = 0;
  let last: Promise<void> = Promise.resolve();

  /** The app tells how things are. */
  const heard = (view: RequestsView) => {
    turn++;
    const mine = out ? ends.view() : null;
    ends.show(mine ? { ...view, settings: mine.settings } : view);
  };

  /** Ask how things are: the computer's address may be another one. */
  const refresh = async () => {
    const asked = turn;
    try {
      const view = await ends.get();
      if (asked === turn && !out) ends.show(view);
    } catch (e) {
      console.warn(e);
    }
  };

  /** Change some settings: shown at once, and sent one after the other, each
   * time all of them as they are by then. */
  const change = (some: Partial<RequestSettings>): Promise<void> => {
    const now = ends.view();
    if (!now) return last;
    ends.show({ ...now, settings: { ...now.settings, ...some } });
    out++;
    last = last.then(async () => {
      try {
        const kept = await ends.set(ends.view()!.settings);
        out--;
        heard(kept);
      } catch (e) {
        out--;
        ends.say(String(e));
        // What is shown is not what the app has.
        if (!out) await refresh();
      }
    });
    return last;
  };

  return { heard, refresh, change };
}

/** The newest request not read yet, 0 when there is none. (Newest first.) */
export const newestUnread = (items: RequestItem[]): number => items.find((r) => r.unread)?.id ?? 0;

/** Requests have been read once they were before somebody for `ms`. `look`: a
 * hand on the panel. One that came in since then waits for a hand of its own:
 * the panel may stay open all night. */
export function reader(newest: () => number, read: () => void, ms: number) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** What the hand found there; 0: nobody is reading. */
  let upTo = 0;
  const stop = () => {
    clearTimeout(timer);
    upTo = 0;
  };
  const look = () => {
    const id = newest();
    if (!id || id <= upTo) return;
    clearTimeout(timer);
    upTo = id;
    timer = setTimeout(() => {
      const now = newest();
      if (now && now <= upTo) read();
      upTo = 0;
    }, ms);
  };
  return { look, stop };
}
