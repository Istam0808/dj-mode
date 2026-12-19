import { test } from "node:test";
import assert from "node:assert/strict";
import { freeDeck, heardBpm, leadDeck, scoreGrade, shiftLabel, shouldAsk } from "./suggest.ts";

test("tempo changes read as a DJ reads them", () => {
  assert.equal(shiftLabel(null), "");
  assert.equal(shiftLabel(0.02), "0%");
  assert.equal(shiftLabel(1.613), "+1.6%");
  assert.equal(shiftLabel(-0.8), "−0.8%");
});

test("scores get a grade and the heard tempo is rounded", () => {
  assert.deepEqual([90, 70, 69, 45, 44, 0].map(scoreGrade), ["good", "good", "ok", "ok", "poor", "poor"]);
  assert.equal(heardBpm(124, 0.016), 126);
  assert.equal(heardBpm(124, 0), 124);
  assert.equal(heardBpm(null, 0.1), null);
});

test("the lead deck is the loudest one playing, else the last loaded", () => {
  const d = (playing: boolean, outGain: number, loaded = true) => ({ loaded, playing, outGain });
  assert.equal(leadDeck([d(true, 0.4), d(true, 0.9), d(false, 0), d(false, 0)], [0, 1], null), 1);
  assert.equal(leadDeck([d(true, 0.4), d(false, 0), d(true, 1), d(false, 0)], [0, 1], null), 0, "C is not on screen");
  assert.equal(leadDeck([d(false, 0), d(false, 0)], [0, 1], 1), 1);
  assert.equal(leadDeck([d(false, 0), d(false, 0, false)], [0, 1], 1), null, "the last loaded was emptied");
  assert.equal(leadDeck([d(false, 0), d(false, 0)], [0, 1], 3), null);
});

test("the next track goes on an empty deck first", () => {
  const d = (playing: boolean, loaded: boolean) => ({ playing, loaded });
  assert.equal(freeDeck([d(true, true), d(false, true), d(false, false), d(false, false)], [0, 1, 2, 3], 0), 2);
  assert.equal(freeDeck([d(true, true), d(false, true)], [0, 1], 0), 1, "else one that does not play");
  assert.equal(freeDeck([d(true, true), d(true, true)], [0, 1], null), null);
  assert.equal(freeDeck([d(false, false), d(true, true)], [0, 1], 0), null, "never the deck playing out");
});

test("the catalogue is asked again only when something heard changed", () => {
  const a = { key: "Kora|Night Drive", bpm: 124, camelot: "8A" };
  assert.equal(shouldAsk(null, a), true);
  assert.equal(shouldAsk(a, { ...a }), false);
  assert.equal(shouldAsk(a, { ...a, bpm: 124.4 }), false);
  assert.equal(shouldAsk(a, { ...a, bpm: 124.5 }), true);
  assert.equal(shouldAsk(a, { ...a, bpm: null }), true);
  assert.equal(shouldAsk(a, { ...a, camelot: "9A" }), true);
  assert.equal(shouldAsk(a, { ...a, key: "Lumen|Harbour" }), true);
});
