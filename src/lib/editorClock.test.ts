import { test } from "node:test";
import assert from "node:assert/strict";
import { clockOf, EditorClock } from "./editorClock.ts";
import type { DeckSnapshot, EngineSnapshot } from "./types.ts";

const deck = (o: Partial<DeckSnapshot>) => ({ loaded: true, playing: false, outGain: 1, trackId: 7, rate: 0, position: 0, ...o }) as DeckSnapshot;
const status = (decks: Partial<DeckSnapshot>[], sandbox: EngineSnapshot["sandbox"] = null) => ({ decks: decks.map(deck), sandbox });

test("whose the cursor is", () => {
  assert.equal(clockOf(null, -1, false), "own");
  assert.equal(clockOf(status([{}]), -1, false), "own");
  assert.equal(clockOf(status([{ loaded: false }]), 0, false), "own");
  // Alone and silent, or with the fader down: the editor's to play.
  assert.equal(clockOf(status([{}, { loaded: false }]), 0, false), "deck");
  assert.equal(clockOf(status([{ playing: true, outGain: 0.01 }]), 0, false), "deck");
  assert.equal(clockOf(status([{ playing: true }]), 0, false), "hall");
  // Started from the editor, it can be stopped from it, until another joins in.
  assert.equal(clockOf(status([{ playing: true }]), 0, true), "ours");
  assert.equal(clockOf(status([{ playing: true }, { playing: true }]), 0, true), "hall");
  // Stopped with the fader up while another track plays: it would sound over it.
  assert.equal(clockOf(status([{}, { playing: true }]), 0, false), "hall");
  assert.equal(clockOf(status([{ outGain: 0 }, { playing: true }]), 0, false), "deck");
  // A rehearsal reaches the headphones only.
  assert.equal(clockOf(status([{ playing: true }, { playing: true }], { deck: 0, position: 1, tempo: 0, gain: 1 }), 0, false), "deck");
});

/** One deck with the track, and what was sent to it. */
function rig(first: Partial<DeckSnapshot> | null) {
  const app = {
    ms: 0,
    d: first && deck(first),
    others: [] as DeckSnapshot[],
    sent: [] as string[],
    now: () => app.ms,
    status: () => ({ decks: [app.d ?? deck({ loaded: false, trackId: 0 }), ...app.others], sandbox: null }),
    deck: () => (app.d ? 0 : -1),
    position: () => app.d!.position,
    send: (_: number, a: { type: string; value?: unknown }) => void app.sent.push(a.value === undefined ? a.type : `${a.type} ${a.value}`),
  };
  const clock = new EditorClock(app);
  clock.duration = 100;
  return { app, clock };
}

test("without a deck the editor keeps the time itself, up to the end", () => {
  const { app, clock } = rig(null);
  clock.moveTo(98);
  clock.toggle();
  app.ms = 1500;
  assert.deepEqual(clock.read(), { at: 99.5, playing: true, rate: 1 });
  // A click while it plays: on from there.
  clock.moveTo(97);
  app.ms = 2500;
  assert.equal(clock.read().at, 98);
  app.ms = 9000;
  assert.deepEqual(clock.read(), { at: 100, playing: false, rate: 0 });
  // Played again from the end: from the beginning.
  clock.toggle();
  assert.equal(clock.read().at, 0);
  clock.moveTo(500);
  assert.equal(clock.read().at, 100);
  assert.deepEqual(app.sent, []);
});

test("a silent deck is driven from the editor", () => {
  const { app, clock } = rig({ position: 30, outGain: 0 });
  assert.equal(clock.read().at, 30);
  clock.moveTo(50);
  // The deck's news come a little later: no way back meanwhile.
  assert.equal(clock.read().at, 50);
  app.d = deck({ position: 50, outGain: 0 });
  app.ms = 300;
  assert.equal(clock.read().at, 50);
  clock.toggle();
  app.d = deck({ position: 51, outGain: 0, playing: true, rate: 1.02 });
  assert.deepEqual(clock.read(), { at: 51, playing: true, rate: 1.02 });
  clock.toggle();
  assert.deepEqual(app.sent, ["seek 50", "play", "pause"]);
});

test("a deck the hall hears is never touched", () => {
  const { app, clock } = rig({ position: 30, playing: true, rate: 1 });
  assert.deepEqual(clock.state(), { deck: 0, mode: "hall", follows: true, playing: true });
  assert.equal(clock.read().at, 30);
  clock.moveTo(60);
  assert.deepEqual([clock.read().at, clock.state().follows, clock.state().playing], [60, false, false]);
  // Played here it is silent, by the editor's own time.
  clock.toggle();
  app.ms = 2000;
  app.d!.position = 32;
  assert.equal(clock.read().at, 62);
  clock.toggle();
  clock.follow();
  assert.deepEqual([clock.read().at, clock.state().follows], [32, true]);
  // «Пауза» while with the deck: the picture stops, the deck goes on.
  clock.toggle();
  app.d!.position = 40;
  assert.deepEqual(clock.read(), { at: 32, playing: false, rate: 0 });
  assert.deepEqual(app.sent, []);
});

test("what the editor started it can stop; what was started again by hand it cannot", () => {
  const { app, clock } = rig({ position: 30 });
  clock.toggle();
  app.d = deck({ position: 31, playing: true, rate: 1 });
  assert.equal(clock.state().mode, "ours");
  clock.toggle();
  assert.deepEqual(app.sent, ["play", "pause"]);
  app.d = deck({ position: 32 });
  assert.equal(clock.state().mode, "deck");
  app.d = deck({ position: 33, playing: true, rate: 1 });
  assert.equal(clock.state().mode, "hall");
  // Another track on the deck is not ours either.
  const two = rig({ position: 30 });
  two.clock.toggle();
  two.app.d = deck({ trackId: 8, playing: true });
  assert.equal(two.clock.state().mode, "hall");
});

test("what the editor started in the hall is not moved by it", () => {
  const { app, clock } = rig({ position: 30 });
  clock.toggle();
  app.d = deck({ position: 90, playing: true, rate: 1 });
  app.ms = 60000;
  // An item is picked, or the time line pressed: only the cursor goes there.
  clock.moveTo(12);
  assert.deepEqual([clock.read().at, clock.state().mode, clock.state().follows], [12, "hall", false]);
  // The button now plays the picture here, silently.
  clock.toggle();
  app.ms += 1000;
  assert.equal(clock.read().at, 13);
  clock.moveTo(20);
  clock.toggle();
  assert.deepEqual(app.sent, ["play"]);
  // Back with the deck, it can still be stopped from here; then it is moved.
  clock.follow();
  assert.deepEqual([clock.read().at, clock.state().mode], [90, "ours"]);
  clock.toggle();
  app.d = deck({ position: 90 });
  assert.equal(clock.state().mode, "deck");
  clock.moveTo(12);
  assert.deepEqual(app.sent, ["play", "pause", "seek 12"]);
});

test("a cued deck with the fader up is not started over the track the hall hears", () => {
  const { app, clock } = rig({ position: 30 });
  app.others = [deck({ trackId: 9, playing: true })];
  clock.toggle();
  app.ms = 1000;
  assert.deepEqual(clock.read(), { at: 31, playing: true, rate: 1 });
  assert.deepEqual(app.sent, []);
  // The other faded out: the button stops what plays here first; then the deck
  // plays from the cursor, not from where it stands.
  app.others = [];
  clock.toggle();
  assert.deepEqual([clock.read().playing, app.sent.length], [false, 0]);
  clock.toggle();
  assert.deepEqual(app.sent, ["seek 31", "play"]);
});

test("the cursor stays when a deck comes or goes", () => {
  const { app, clock } = rig(null);
  clock.moveTo(20);
  app.d = deck({ position: 0 });
  assert.equal(clock.read().at, 20);
  clock.follow();
  app.d.position = 5;
  assert.equal(clock.read().at, 5);
  app.d = null;
  assert.deepEqual([clock.read().at, clock.state().mode, clock.state().follows], [5, "own", false]);
});
