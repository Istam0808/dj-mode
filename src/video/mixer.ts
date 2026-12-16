// Decisions about the picture that need no browser: which deck each side
// shows, how far the mix is by what is heard, the beat, and what to do to
// keep a film in step with its deck.
import type { DeckSnapshot } from "../lib/types";

/** Decks on the left of the mixer (A, C) and on the right (B, D). */
const SIDES = [
  [0, 2],
  [1, 3],
];

function score(d: DeckSnapshot | undefined): number {
  if (!d?.loaded) return -1;
  return d.outGain + (d.playing ? 1 : 0);
}

/** The deck each side shows: the loudest playing one of its decks. */
export function pickSides(decks: DeckSnapshot[], prev: [number, number] = [0, 1]): [number, number] {
  return SIDES.map((side, k) => {
    let best = prev[k];
    let bestScore = score(decks[best]);
    for (const i of side) {
      const s = score(decks[i]);
      if (s > bestScore + 0.02) {
        best = i;
        bestScore = s;
      }
    }
    return best;
  }) as [number, number];
}

/** Where the picture's crossfader is (0 left … 1 right) by what is heard;
 * `prev` when nothing is. */
export function audioMix(decks: DeckSnapshot[], left: number, right: number, prev: number): number {
  const heard = (d: DeckSnapshot | undefined) => (d?.loaded && d.playing ? d.outGain : 0);
  let l = heard(decks[left]);
  let r = heard(decks[right]);
  if (l + r < 0.001) {
    // Nothing playing: by the faders of what is loaded.
    l = decks[left]?.loaded ? decks[left].outGain : 0;
    r = decks[right]?.loaded ? decks[right].outGain : 0;
  }
  if (l + r < 0.001) return prev;
  return r / (l + r);
}

/** Where in the beat a deck is, 0…1, or null without a grid. */
export function beatPhase(d: DeckSnapshot | undefined, position: number): number | null {
  if (!d?.loaded || !d.bpm) return null;
  const beats = ((position - d.firstBeat) * d.bpm) / 60;
  return beats - Math.floor(beats);
}

export type VideoStep =
  | { kind: "seek"; to: number }
  | { kind: "play"; rate: number }
  | { kind: "rate"; rate: number }
  | { kind: "pause" }
  | { kind: "none" };

/** A film is this far off: jump. */
const JUMP = 0.25;
/** Paused or scratching: follow closer than this. */
const STILL = 0.04;

/** The one thing to do now so the film (at `at`, `paused`, `rate`) keeps
 * to the deck (at `target`, `playing` at `deckRate`). */
export function syncStep(at: number, paused: boolean, rate: number, target: number, playing: boolean, deckRate: number, duration: number): VideoStep {
  const end = Math.max(0, duration - 0.05);
  const want = Math.min(target, end);
  const drift = at - want;
  if (playing && deckRate > 0.05 && target < end) {
    if (Math.abs(drift) > JUMP) return { kind: "seek", to: Math.min(end, want + 0.08 * deckRate) };
    // Catch up gently: a little faster or slower than the deck.
    const r = Math.max(0.25, Math.min(4, deckRate * (1 - Math.max(-0.1, Math.min(0.1, drift * 0.8)))));
    if (paused) return { kind: "play", rate: r };
    if (Math.abs(r - rate) > 0.01) return { kind: "rate", rate: r };
    return { kind: "none" };
  }
  if (!paused) return { kind: "pause" };
  if (Math.abs(drift) > STILL) return { kind: "seek", to: want };
  return { kind: "none" };
}

/** The part of the screen a picture of aspect `content` takes, whole
 * and centred, on a screen of aspect `screen`: width and height, 0…1. */
export function fit(content: number, screen: number): [number, number] {
  if (!(content > 0) || !(screen > 0)) return [1, 1];
  return [Math.min(1, content / screen), Math.min(1, screen / content)];
}
