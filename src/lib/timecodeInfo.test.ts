import { test } from "node:test";
import assert from "node:assert/strict";
import { codeText, hasCode, learnWith, liveText, nextMode, placeText, recordSwitch, speedText, withRecord, type Learning, type LearnSide } from "./timecodeInfo.ts";
import type { TimecodeDeck } from "./types.ts";

const deck: TimecodeDeck = {
  input: 0,
  tone: 1000,
  rpm45: false,
  reverse: false,
  mode: "smart",
  record: "own",
  learned: { bits: 20, taps: 9, origin: 1, feature: 0, invert: false },
};

test("the modes go round", () => {
  assert.equal(nextMode("relative"), "absolute");
  assert.equal(nextMode("absolute"), "smart");
  assert.equal(nextMode("smart"), "relative");
});

test("a mode other than relative needs a record with a code", () => {
  assert.ok(hasCode(deck));
  assert.ok(hasCode({ ...deck, record: "learned" }));
  assert.ok(!hasCode({ ...deck, record: "learned", learned: null }));
  assert.ok(!hasCode({ ...deck, record: "tone" }));
  assert.equal(withRecord(deck, "learned", { tone: 1000.2, reverse: true }).mode, "smart");
  const tone = withRecord({ ...deck, reverse: true }, "tone", { tone: 2000, reverse: false });
  assert.deepEqual([tone.mode, tone.tone, tone.reverse, tone.learned], ["relative", 2000, false, deck.learned], "what was learned stays");
});

test("a learned record comes back as it was last calibrated", () => {
  const put = recordSwitch();
  const learned: TimecodeDeck = { ...deck, record: "learned", tone: 1000.2 };
  const again = (d: TimecodeDeck, over: string) => put(0, put(0, d, over).next, "learned");
  assert.deepEqual([again(learned, "own").next.tone, again(learned, "own").known], [1000.2, true]);
  // Calibrated since: other than when it was learned.
  const { next } = again({ ...learned, tone: 1012, reverse: true }, "2000");
  assert.deepEqual([next.record, next.tone, next.reverse], ["learned", 1012, true]);
  const own = put(0, { ...learned, reverse: true }, "own").next;
  assert.deepEqual([own.record, own.tone, own.reverse], ["own", 1000, false]);
  // Nothing is known of another deck's.
  assert.deepEqual([put(1, own, "learned").known, put(1, own, "learned").next.tone], [false, 1000]);
});

test("a record is learned to the end, whatever became of the window", async () => {
  const shown: (Learning | null)[] = [];
  const said: [string, boolean][] = [];
  const stored: [number, TimecodeDeck][] = [];
  let tell: (l: Learning) => void = () => {};
  let heard = 0;
  let end: { resolve(d: TimecodeDeck): void; reject(e: unknown): void } | null = null;
  const side: LearnSide = {
    learn: () => new Promise((resolve, reject) => (end = { resolve, reject })),
    hear: async (on) => {
      tell = on;
      heard++;
      return () => void heard--;
    },
    show: (l) => shown.push(l),
    learned: (i, d) => stored.push([i, d]),
    tell: (text, bad) => said.push([text, bad]),
  };
  const listen: Learning = { deck: 1, phase: "listen", secs: 5 };
  const got: TimecodeDeck = { ...deck, record: "learned", tone: 1000.24, learned: { ...deck.learned!, bits: 22 } };
  const run = learnWith(side, 1, "Дека B");
  await new Promise(setImmediate);
  tell(listen);
  end!.resolve(got);
  await run;
  tell(listen);
  assert.deepEqual(shown, [{ deck: 1, phase: "wait", secs: 0 }, listen, null], "a late word does not bring the line back");
  assert.deepEqual(stored, [[1, got]]);
  assert.deepEqual(said, [["Дека B: пластинка выучена, код 22 бита, тон 1000.2 Гц", false]]);

  const failed = learnWith(side, 0, "Дека A");
  await new Promise(setImmediate);
  end!.reject("Сигнала не слышно");
  await failed;
  assert.deepEqual([stored.length, said[1], shown.at(-1), heard], [1, ["Сигнала не слышно", true], null, 0]);
});

test("the length of a code in words", () => {
  const words = [12, 20, 21, 22, 23, 24, 25, 31, 32].map((bits) => codeText({ bits }));
  assert.deepEqual(words, ["код 12 бит", "код 20 бит", "код 21 бит", "код 22 бита", "код 23 бита", "код 24 бита", "код 25 бит", "код 31 бит", "код 32 бита"]);
});

test("speed and place in words", () => {
  assert.equal(speedText(1.012), "+1.2%");
  assert.equal(speedText(0.98), "−2.0%");
  assert.equal(speedText(0.01), "стоит");
  assert.equal(speedText(-1), "назад 1.00×");
  assert.equal(placeText(207.9), "03:27");
  assert.equal(placeText(0), "00:00");
  assert.equal(placeText(-1.5), "−00:01", "the run-in");
  assert.equal(placeText(-0.4), "00:00");
  const live = { speed: 1, signal: true, code: true, locked: true, pos: 207 };
  assert.equal(liveText(live), "+0.0% · 03:27");
  assert.equal(liveText({ ...live, locked: false }), "+0.0% · ищу место…");
  assert.equal(liveText({ ...live, pos: null }), "+0.0% · ищу место…");
  assert.equal(liveText({ ...live, code: false }), "+0.0%", "a plain tone has no place");
  assert.equal(liveText({ ...live, signal: false }), "нет сигнала");
});
