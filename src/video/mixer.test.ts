// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { DeckSnapshot } from "../lib/types.ts";
import { audioMix, beatPhase, carried, fit, glide, heardDecks, pickSides, syncStep } from "./mixer.ts";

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

test("the picture follows the mix smoothly, but begins where it is", () => {
  assert.equal(glide(null, 1, 1 / 60), 1, "a new stage has nothing to come from");
  let mix = 0;
  for (let i = 0; i < 6; i++) mix = glide(mix, 1, 1 / 60);
  assert.ok(mix > 0.75 && mix < 0.85, `${mix}`);
  for (let i = 0; i < 30; i++) mix = glide(mix, 1, 1 / 60);
  assert.equal(mix, 1, "it gets there");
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

test("between two reports a deck goes on, and round its loop", () => {
  const d = { position: 10, rate: 1.5, duration: 60, loop: null };
  assert.equal(carried(d, 0.02), 10.03);
  assert.equal(carried({ ...d, rate: 0 }, 0.02), 10);
  assert.equal(carried({ ...d, position: 59.99 }, 0.1), 60);
  assert.equal(carried({ ...d, position: 0.01, rate: -1 }, 0.1), 0);
  // What is behind the loop, or before it, is not shown for a moment.
  const loop = { start: 8, end: 10, active: true };
  const near = (a: number, b: number) => assert.ok(Math.abs(a - b) < 1e-9, `${a} is not ${b}`);
  near(carried({ ...d, position: 9.99, loop }, 0.02), 8.02);
  near(carried({ ...d, position: 8.01, rate: -1, loop }, 0.02), 9.99);
  near(carried({ ...d, position: 9.99, loop: { ...loop, active: false } }, 0.02), 10.02);
  near(carried({ ...d, position: 12, loop }, 0.02), 12.03);
});

test("during a rehearsal the screen shows what the hall hears", () => {
  const decks = [deck({ playing: true, position: 5, rate: 1, outGain: 0 }), deck({ playing: true, position: 70, rate: 1, outGain: 1 }), empty, empty];
  assert.equal(heardDecks(decks, null), decks);
  const heard = heardDecks(decks, { deck: 0, position: 40, tempo: 0.05, gain: 0.8 });
  assert.deepEqual([heard[0].position, heard[0].rate, heard[0].playing, heard[0].outGain], [40, 1.05, true, 0.8]);
  assert.deepEqual([heard[1].playing, heard[1].outGain], [false, 0]);
  assert.equal(audioMix(heard, ...pickSides(heard), 0.5), 0);
});

test("a deck that is only rehearsed on stands still for the picture", () => {
  const sandbox = { deck: 0, position: 40, tempo: 0, gain: 1 };
  const at = (position: number, trackId = 8) => [deck({ playing: true, trackId: 7 }), deck({ playing: true, position, rate: 1, duration: 200, trackId }), empty, empty];
  // Every report has it further on; its film must not be sent after it.
  let was = heardDecks(at(70), null);
  for (const position of [70.06, 70.12, 95]) {
    was = heardDecks(at(position), sandbox, was);
    assert.equal(was[1].position, 70);
    assert.equal(carried(was[1], 0.05), 70, "nor between two reports");
    assert.deepEqual(syncStep(70, true, 1, carried(was[1], 0.05), was[1].playing, was[1].rate, 200), { kind: "none" });
  }
  // Another track on it: not at the place of the one before.
  was = heardDecks(at(3, 9), sandbox, was);
  assert.equal(was[1].position, 3);
  assert.equal(heardDecks(at(3.06, 9), sandbox, was)[1].position, 3);
  // The rehearsal is over: where the deck really is.
  assert.equal(heardDecks(at(12, 9), null, was)[1].position, 12);
});

test("a picture fits the screen whole", () => {
  assert.deepEqual(fit(16 / 9, 16 / 9), [1, 1]);
  assert.deepEqual(fit(4 / 3, 16 / 9), [0.75, 1]);
  assert.deepEqual(fit(2, 1), [1, 0.5]);
  assert.deepEqual(fit(0, 1), [1, 1]);
});
