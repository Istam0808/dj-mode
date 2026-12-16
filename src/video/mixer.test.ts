// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { DeckSnapshot } from "../lib/types.ts";
import { audioMix, beatPhase, fit, pickSides, syncStep } from "./mixer.ts";

const deck = (o: Partial<DeckSnapshot>) => ({ loaded: true, playing: false, outGain: 0, bpm: null, firstBeat: 0, ...o }) as DeckSnapshot;
const empty = deck({ loaded: false });

test("each side shows its loudest playing deck", () => {
  const decks = [deck({ outGain: 1 }), deck({ outGain: 1 }), empty, empty];
  assert.deepEqual(pickSides(decks), [0, 1]);
  // C plays on the left, A only has its fader up.
  decks[2] = deck({ playing: true, outGain: 0.5 });
  assert.deepEqual(pickSides(decks), [2, 1]);
  // Even: the side keeps what it showed.
  decks[0] = deck({ playing: true, outGain: 0.5 });
  assert.deepEqual(pickSides(decks, [2, 1]), [2, 1]);
  assert.deepEqual(pickSides(decks, [0, 1]), [0, 1]);
  assert.deepEqual(pickSides([empty, empty, empty, empty], [0, 3]), [0, 3]);
});

test("the mix follows what is heard", () => {
  const a = deck({ playing: true, outGain: 1 });
  const b = deck({ playing: true, outGain: 0 });
  assert.equal(audioMix([a, b], 0, 1, 0.5), 0);
  b.outGain = 1;
  assert.equal(audioMix([a, b], 0, 1, 0), 0.5);
  a.playing = false;
  assert.equal(audioMix([a, b], 0, 1, 0), 1, "only B is heard");
  b.playing = false;
  b.outGain = 0.25;
  assert.equal(audioMix([a, b], 0, 1, 0), 0.2, "nothing playing: by the faders");
  assert.equal(audioMix([empty, empty], 0, 1, 0.7), 0.7, "nothing at all: as it was");
});

test("beat phase from the grid", () => {
  const d = deck({ bpm: 120, firstBeat: 0.1 });
  assert.ok(Math.abs((beatPhase(d, 0.35) ?? -1) - 0.5) < 1e-9);
  assert.ok(Math.abs((beatPhase(d, 0.1) ?? -1) - 0) < 1e-9);
  assert.ok(Math.abs((beatPhase(d, 0) ?? -1) - 0.8) < 1e-9, "before the first beat");
  assert.equal(beatPhase(deck({}), 1), null);
});

test("a film keeps to its deck", () => {
  // Playing, close: play at about the deck's speed.
  assert.deepEqual(syncStep(10, true, 1, 10, true, 1, 60), { kind: "play", rate: 1 });
  // Slightly behind: a little faster; already at that rate: nothing.
  const s = syncStep(9.9, false, 1, 10, true, 1, 60);
  assert.equal(s.kind, "rate");
  assert.ok(s.kind === "rate" && s.rate > 1 && s.rate <= 1.1);
  assert.deepEqual(syncStep(10, false, 1.05, 10, true, 1.05, 60), { kind: "none" });
  // Far off (a jump, a loop): seek a little ahead.
  assert.deepEqual(syncStep(30, false, 1, 10, true, 1, 60), { kind: "seek", to: 10.08 });
  // Stopped or scratching: pause, then follow the position.
  assert.deepEqual(syncStep(10, false, 1, 10, false, 0, 60), { kind: "pause" });
  assert.deepEqual(syncStep(10, true, 1, 10.5, false, 0, 60), { kind: "seek", to: 10.5 });
  assert.deepEqual(syncStep(10.5, true, 1, 10.52, true, -1, 60), { kind: "none" });
  // The track runs on past a shorter film: it waits on its last frame.
  assert.deepEqual(syncStep(59.95, true, 1, 70, true, 1, 60), { kind: "none" });
});

test("a picture fits the screen whole", () => {
  assert.deepEqual(fit(16 / 9, 16 / 9), [1, 1]);
  assert.deepEqual(fit(4 / 3, 16 / 9), [0.75, 1]);
  assert.deepEqual(fit(2, 1), [1, 0.5]);
  assert.deepEqual(fit(0, 1), [1, 1]);
});
