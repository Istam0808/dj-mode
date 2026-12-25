// The cursor of the video editor: where in the track it is, and who moves it.
// No Tauri here: the decks come from outside, tested with node.
import type { DeckAction, DeckSnapshot, EngineSnapshot } from "./types.ts";

type Status = Pick<EngineSnapshot, "decks" | "sandbox">;

/** Heard at all, as the screen's titles count it. */
const HEARD = 0.05;
/** The decks' status is this late at most: until then a place just sent to a
 * deck is believed, or the cursor would blink back. */
const LATE_MS = 250;

/**
 * Who moves the cursor. "own": no deck has the track, the editor keeps the
 * time itself. "deck": a deck has it, and the editor starts, stops and moves
 * it. "hall": the audience hears that deck, or would hear it over another
 * track once it started, and the editor keeps its hands off it. "ours": the
 * hall hears it alone, and the editor has started it (`ours`): it can stop it,
 * but not move it, or a click on an item would make the track jump.
 * In the sandbox nothing done on the decks reaches the hall.
 */
export function clockOf(status: Status | null, deck: number, ours: boolean): "own" | "deck" | "ours" | "hall" {
  const d = status?.decks[deck];
  if (!status || !d?.loaded) return "own";
  if (status.sandbox || d.outGain <= HEARD) return "deck";
  const heard = (x: DeckSnapshot | undefined) => !!x?.loaded && x.playing && x.outGain > HEARD;
  if (status.decks.some((x, i) => i !== deck && heard(x))) return "hall";
  return !heard(d) ? "deck" : ours ? "ours" : "hall";
}

export interface Decks {
  /** Milliseconds. */
  now(): number;
  status(): Status | null;
  /** The deck with the editor's track, -1: none. */
  deck(): number;
  position(deck: number, now: number): number;
  send(deck: number, action: DeckAction): void;
}

export class EditorClock {
  duration = 0;
  /** With the deck. */
  private follows: boolean;
  /** Its own time: `at`, and since when it runs. */
  private at = 0;
  private plays = false;
  private since = 0;
  /** The track (its id on the deck) started from here, and whether it has been
   * seen playing since. */
  private ours = 0;
  private seen = false;
  private sent = -Infinity;

  private app: Decks;

  constructor(app: Decks) {
    this.app = app;
    this.follows = app.deck() >= 0;
  }

  /** What there is to say of it. */
  state() {
    const deck = this.app.deck();
    const status = this.app.status();
    const d = status?.decks[deck];
    if (this.ours && d?.trackId === this.ours && d.playing) this.seen = true;
    else if (this.ours && (this.seen || d?.trackId !== this.ours)) this.ours = 0;
    // (With the cursor elsewhere the button is for the picture here.)
    return { deck, mode: clockOf(status, deck, this.ours !== 0 && this.follows), follows: this.follows && deck >= 0, playing: this.read().playing };
  }

  /** The cursor now. */
  read(): { at: number; playing: boolean; rate: number } {
    const now = this.app.now();
    const deck = this.app.deck();
    const d = this.app.status()?.decks[deck];
    if (this.follows && d) {
      if (now - this.sent >= LATE_MS) this.at = this.app.position(deck, now);
      return { at: this.at, playing: d.playing, rate: d.rate };
    }
    // The deck was emptied: the cursor stays where it was left.
    if (this.follows) this.stand(this.at, false);
    let at = this.at + (this.plays ? (now - this.since) / 1000 : 0);
    if (at >= this.duration) {
      at = this.duration;
      this.stand(at, false);
    }
    return { at, playing: this.plays, rate: this.plays ? 1 : 0 };
  }

  moveTo(t: number) {
    const at = Math.max(0, Math.min(this.duration, t));
    const { deck, mode, follows } = this.state();
    if (mode === "deck") this.lead(deck, at);
    else this.stand(at, !follows && this.plays);
  }

  /** Play, or stop. */
  toggle() {
    const { deck, mode, follows, playing } = this.state();
    const { at } = this.read();
    if (mode === "ours") this.app.send(deck, { type: "pause" });
    else if (mode === "deck" && (follows || !playing)) {
      if (!follows) this.lead(deck, at);
      const d = this.app.status()!.decks[deck];
      if (!d.playing) {
        this.ours = d.trackId;
        this.seen = false;
      }
      this.app.send(deck, { type: d.playing ? "pause" : "play" });
    } else if (playing) {
      // (The deck itself plays on: the picture stops here.)
      this.stand(at, false);
    } else {
      this.stand(at >= this.duration - 0.05 ? 0 : at, true);
    }
  }

  /** Back to where the deck is. */
  follow() {
    this.follows = this.app.deck() >= 0;
    this.sent = -Infinity;
  }

  private stand(at: number, plays: boolean) {
    this.follows = false;
    this.at = at;
    this.plays = plays;
    this.since = this.app.now();
  }

  private lead(deck: number, at: number) {
    this.follows = true;
    this.plays = false;
    this.at = at;
    this.sent = this.app.now();
    this.app.send(deck, { type: "seek", value: at });
  }
}
