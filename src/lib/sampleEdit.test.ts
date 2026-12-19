import { test } from "node:test";
import assert from "node:assert/strict";
import { decibels, followChoices, following, keyState, readBpm, semitones, stemsLabel, toggleStem } from "./sampleEdit.ts";

test("stems switch on and off", () => {
  assert.equal(toggleStem(0, 1), 30, "all but the voice");
  assert.equal(toggleStem(30, 1), 0, "all again");
  assert.equal(toggleStem(4, 4), 0, "the last one off: all");
  assert.equal(toggleStem(4, 8), 12);
  assert.equal(stemsLabel(0), "весь звук");
  assert.equal(stemsLabel(12), "бас, бочка");
});

test("how a sample follows the deck", () => {
  assert.equal(following("drop", "syncLock", 120), "flat");
  assert.equal(following("drop", "pitched", null), "pitched");
  assert.equal(following("loop", "syncLock", null), "flat");
  assert.equal(following("loop", "syncStart", 120), "syncStart");
  assert.deepEqual(
    followChoices("drop", null).map((f) => f.id),
    ["flat", "pitched"],
  );
  const loop = followChoices("loop", null);
  assert.equal(loop.length, 4);
  assert.equal(loop[3].off, "Нужен темп сэмпла");
  assert.equal(followChoices("loop", 124)[3].off, null);
});

test("words for numbers", () => {
  assert.equal(semitones(2), "+2 полутона");
  assert.equal(semitones(-1), "−1 полутон");
  assert.equal(semitones(5), "+5 полутонов");
  assert.equal(semitones(0.54), "+0.5 полутона");
  assert.equal(decibels(-3.4), "−3.5 дБ");
  assert.equal(decibels(0), "0 дБ");
  assert.equal(readBpm(" 124,5 "), 124.5);
  assert.equal(readBpm(""), null);
  assert.equal(readBpm("12"), undefined);
  assert.equal(keyState({ key: null, keyMatch: "exact", shift: 0 }).startsWith("Нужна"), true);
  assert.equal(keyState({ key: "Am", keyMatch: "exact", shift: -2 }), "Сейчас сдвинут на −2 полутона");
  assert.equal(keyState({ key: "Am", keyMatch: "off", shift: 0 }), "");
});
