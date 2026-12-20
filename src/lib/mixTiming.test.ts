import { test } from "node:test";
import assert from "node:assert/strict";
import { adviceLine, barsLabel, countdown, inBlend, mixLine, mixPair, nextStart, partLabel, phraseAt, whyText } from "./mixTiming.ts";
import type { MixAdvice } from "./types.ts";

const advice = (patch: Partial<MixAdvice> = {}): MixAdvice => ({
  from: "/a.mp3",
  to: "/b.mp3",
  outAt: 224,
  len: 15.5,
  mode: "smart",
  bars: 8,
  inAt: 32,
  dropIn: 15.5,
  whyOut: "outro",
  whyIn: "drop",
  outroBars: 16,
  introBars: 8,
  shift: null,
  half: false,
  key: null,
  clash: false,
  keyFix: null,
  keyLock: false,
  ...patch,
});

test("the countdown shows time, then bars, then now, then too late", () => {
  assert.deepEqual(countdown(224, 15.5, 182, 0, 20), { kind: "secs", text: "↘ 0:42" });
  assert.deepEqual(countdown(224, 15.5, 182, 0, null), { kind: "secs", text: "↘ 0:42" }, "no grid: always time");
  assert.deepEqual(countdown(224, 15.5, 210, 0, 7.2), { kind: "bars", text: "↘ 8 т." });
  assert.deepEqual(countdown(224, 15.5, 216, 0, 4), { kind: "bars", text: "↘ 4 т." });
  assert.deepEqual(countdown(224, 15.5, 223.99, 0, 0.01), { kind: "bars", text: "↘ 1 т." });
  assert.deepEqual(countdown(224, 15.5, 224, 0, 0), { kind: "now", text: "↘ сейчас" });
  assert.deepEqual(countdown(224, 15.5, 239, 0, null), { kind: "now", text: "↘ сейчас" });
  assert.deepEqual(countdown(224, 15.5, 239.5, 0, null), { kind: "late", text: "↘ поздно" });
});

test("the countdown is in time as heard: a faster deck gets there sooner", () => {
  assert.equal(countdown(224, 15.5, 164, 0.2, 30).text, "↘ 0:50");
  assert.equal(countdown(224, 15.5, 164, -0.2, 30).text, "↘ 1:15");
  assert.equal(countdown(224, 15.5, 164, 0, 30).text, "↘ 1:00");
});

test("bars and beats are counted in good Russian", () => {
  assert.equal(barsLabel(4), "1 такт");
  assert.equal(barsLabel(16), "4 такта");
  assert.equal(barsLabel(32), "8 тактов");
  assert.equal(barsLabel(44), "11 тактов");
  assert.equal(barsLabel(84), "21 такт");
  assert.equal(barsLabel(6), "6 долей");
  assert.equal(barsLabel(2), "2 доли");
  assert.equal(barsLabel(1), "1 доля");
  assert.equal(barsLabel(2.5), "2,5 доли");
});

test("every reason has words, and Mix points say which one", () => {
  assert.equal(whyText("hand"), "точка Mix out");
  assert.equal(whyText("hand", "in"), "точка Mix in");
  assert.equal(whyText("outro"), "начало аутро");
  assert.equal(whyText("phrase"), "граница фразы");
  assert.equal(whyText("bar"), "граница такта");
  assert.equal(whyText("late"), "ближайшая граница — запланированное время прошло");
  assert.equal(whyText("drop", "in"), "дроп B совпадёт с концом перехода");
  assert.equal(whyText("intro", "in"), "с начала интро — оно короче перехода");
  assert.equal(whyText("firstBar", "in"), "с первого такта");
  assert.equal(whyText("cue", "in"), "с кью-точки");
});

test("parts are named in capitals", () => {
  assert.deepEqual((["intro", "main", "break", "drop", "outro"] as const).map(partLabel), ["ИНТРО", "ОСНОВА", "БРЕЙК", "ДРОП", "АУТРО"]);
});

test("a mix reads as out → in · length", () => {
  assert.equal(mixLine(advice()), "3:44 → 0:32 · 8 т.");
  assert.equal(mixLine(advice({ inAt: null, bars: 16 })), "3:44 · 16 т.");
  assert.equal(mixLine(advice({ mode: "fade", bars: null, len: 12 })), "3:44 → 0:32 · 12 с");
  assert.equal(mixLine(advice({ mode: "cut", bars: null, len: 0 })), "3:44 → 0:32");
});

test("tempo and key advice says what to do", () => {
  assert.equal(adviceLine(advice({ shift: -1.6, key: "adjacent" }), false), "Темп B −1.6 % · тональность: соседний тон");
  assert.equal(adviceLine(advice({ shift: 0.02, key: "same" }), false), "Темп B 0 % · тональность: тот же тон");
  assert.equal(adviceLine(advice({ shift: 1.6, half: true }), false), "Темп B +1.6 %, вдвое");
  assert.equal(adviceLine(advice(), false), "", "nothing known: nothing to say");
});

test("clashing keys get a Key Match shift", () => {
  const a = advice({ shift: 1.6, clash: true, keyFix: 1, keyLock: true });
  assert.equal(adviceLine(a, false), "Темп B +1.6 % · тональности не сочетаются — Key Match на B +1 полутон");
  assert.equal(adviceLine(advice({ clash: true, keyFix: -2 }), false), "тональности не сочетаются — Key Match на B −2 полутона");
  assert.equal(adviceLine(advice({ clash: true }), false), "тональности не сочетаются");
});

test("a tempo change that moves the pitch asks for Key Lock, unless it is on", () => {
  const a = advice({ shift: 3, key: "adjacent", keyLock: true });
  assert.equal(adviceLine(a, false), "Темп B +3.0 % · тональность: соседний тон · включите Key Lock на B");
  assert.equal(adviceLine(a, true), "Темп B +3.0 % · тональность: соседний тон");
});

test("the phrase the playhead is in", () => {
  const phrases = [1, 16.5, 32, 47.5];
  assert.equal(phraseAt(phrases, 0.5), null, "before the first bar");
  assert.deepEqual(phraseAt(phrases, 1), { n: 1, of: 4 });
  assert.deepEqual(phraseAt(phrases, 16.49), { n: 2, of: 4 }, "a playhead a hair early counts");
  assert.deepEqual(phraseAt(phrases, 40), { n: 3, of: 4 });
  assert.deepEqual(phraseAt(phrases, 300), { n: 4, of: 4 });
  assert.equal(phraseAt([], 10), null);
});

test("the mix goes from the loudest deck playing into the deck loaded last", () => {
  const d = (playing: boolean, outGain: number, analysed = true, loaded = true) => ({ loaded, playing, outGain, analysed });
  const all = [0, 1, 2, 3];
  assert.deepEqual(mixPair([d(true, 0.4), d(true, 0.9), d(false, 0), d(false, 0)], all, [3, 2], null), { from: 1, to: 2 });
  assert.deepEqual(mixPair([d(true, 1), d(false, 0), d(false, 0), d(false, 0)], all, [1, 3, 2], null), { from: 0, to: 2 });
  assert.deepEqual(mixPair([d(true, 1), d(false, 0), d(false, 0, false), d(false, 0)], all, [1, 3, 2], null), { from: 0, to: 3 }, "C is not analysed yet");
  assert.deepEqual(mixPair([d(true, 1), d(false, 0), d(false, 0), d(false, 0)], [0, 1], [1, 3, 2], null), { from: 0, to: 1 }, "C and D are not on screen");
  assert.deepEqual(mixPair([d(true, 1), d(false, 0)], [0, 1], [], null), { from: 0, to: 1 }, "loaded before anyone watched");
  assert.deepEqual(mixPair([d(true, 1), d(true, 0.5)], [0, 1], [1], null), { from: 0, to: null }, "B plays already");
  assert.deepEqual(mixPair([d(true, 1), d(false, 0, true, false)], [0, 1], [1], null), { from: 0, to: null }, "B is empty");
  assert.equal(mixPair([d(false, 0), d(false, 0)], [0, 1], [0, 1], null), null, "nothing plays");
  assert.deepEqual(mixPair([d(true, 1), d(false, 0)], [0, 1], [], { on: false, deck: 1 }), { from: 0, to: 1 }, "Automix off");
});

test("with Automix on, the mix goes from its deck into the other one", () => {
  const d = (playing: boolean, outGain: number) => ({ loaded: true, playing, outGain, analysed: true });
  assert.deepEqual(mixPair([d(true, 0.2), d(true, 1)], [0, 1], [1], { on: true, deck: 0 }), { from: 0, to: 1 });
  assert.deepEqual(mixPair([d(false, 0), d(false, 0)], [0, 1], [], { on: true, deck: 1 }), { from: 1, to: 0 });
  assert.equal(mixPair([d(false, 0), d(false, 0)], [0, 1], [], { on: true, deck: null }), null, "Automix between tracks");
});

test("the plan holds from just before its start to the end of the blend", () => {
  const a = advice();
  assert.equal(inBlend(a, 221), false, "the planner still has it ahead");
  assert.equal(inBlend(a, 222.85), true, "the planner would take it as gone by");
  assert.equal(inBlend(a, 230), true);
  assert.equal(inBlend(a, 239.5), false, "the blend is over: plan again");
});

test("plans are asked again when the playhead reaches the soonest start ahead", () => {
  const plans = [advice({ outAt: 240 }), null, advice({ outAt: 224 }), advice({ outAt: 300 })];
  assert.equal(nextStart(plans, 60), 224);
  assert.equal(nextStart(plans, 222.5), 240, "224 is gone by: the planner moved it already");
  assert.equal(nextStart([advice({ outAt: 224, whyOut: "late", bars: null })], 224), null, "a late plan from the playhead waits for nothing");
  assert.equal(nextStart([null], 0), null);
});
