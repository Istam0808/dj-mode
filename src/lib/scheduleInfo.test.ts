import { test } from "node:test";
import assert from "node:assert/strict";
import { actLabel, actReady, blank, clock, countdown, describe, emptyAct, endsItself, eventName, join, lay, length, parseClock, split, times } from "./scheduleInfo.ts";
import type { ScheduleAct, ScheduleEvent } from "./types.ts";

test("lengths go to the largest whole unit and back", () => {
  assert.deepEqual(split(300), { n: 5, unit: "min" });
  assert.deepEqual(split(7200), { n: 2, unit: "h" });
  assert.deepEqual(split(90), { n: 90, unit: "s" });
  assert.deepEqual(split(0), { n: 0, unit: "s" });
  assert.equal(join(5, "min"), 300);
  assert.equal(join(1.5, "h"), 5400);
  assert.equal(join(-3, "s"), 0);
  assert.equal(join(NaN, "s"), 0);
});

test("times of day", () => {
  assert.equal(clock(22 * 60 + 30), "22:30");
  assert.equal(clock(5), "00:05");
  assert.equal(parseClock("22:30"), 1350);
  assert.equal(parseClock("7.05"), 425);
  assert.equal(parseClock("24:00"), null);
  assert.equal(parseClock("abc"), null);
});

test("lengths and countdowns in words", () => {
  assert.equal(length(45), "45 с");
  assert.equal(length(90), "1 мин 30 с");
  assert.equal(length(5400), "1 ч 30 мин");
  assert.equal(length(3600), "1 ч");
  assert.equal(countdown(42), "0:42");
  assert.equal(countdown(725), "12:05");
  assert.equal(countdown(4830), "1 ч 20 мин");
});

test("an event in one line", () => {
  const e: ScheduleEvent = { ...blank(), id: 1, act: { kind: "text", text: "С днём рождения, Аня!" } };
  assert.equal(describe(e), "через 5 мин");
  assert.equal(eventName(e), "С днём рождения, Аня!");
  const jingle: ScheduleEvent = {
    ...e,
    name: "Джингл",
    when: { kind: "at", minute: 21 * 60 },
    stop: { kind: "for", secs: 30 },
    repeat: { every: 1800, times: 4 },
  };
  assert.equal(describe(jingle), "в 21:00 · на 30 с · каждые 30 мин, 4 раза");
  assert.deepEqual([1, 2, 5, 12, 22].map(times), ["1 раз", "2 раза", "5 раз", "12 раз", "22 раза"]);
  assert.equal(eventName(jingle), "Джингл");
  const late: ScheduleEvent = { ...e, when: { kind: "after", secs: 0 }, stop: { kind: "until", minute: 0 } };
  assert.equal(describe(late), "сразу · до 00:00");
  assert.equal(eventName({ ...e, act: { kind: "track", path: "/m/Intro Mix.mp3" } }), "Intro Mix");
});

test("the timeline", () => {
  const from = 1_000_000;
  const span = 1000;
  const m = lay(
    [
      { id: 1, at: from + 100, until: from + 300 },
      { id: 1, at: from + 900, until: from + 1500 },
      { id: 2, at: from + 500, until: null },
      { id: 3, at: from + 2000, until: null },
      { id: 4, at: from - 30, until: null },
      { id: 5, at: from - 90, until: null },
    ],
    from,
    span,
  );
  assert.deepEqual(m.get(1), [
    { at: from + 100, until: from + 300, left: 10, width: 20 },
    { at: from + 900, until: from + 1500, left: 90, width: 10 },
  ]);
  assert.deepEqual(m.get(2), [{ at: from + 500, until: null, left: 50, width: 0 }]);
  assert.equal(m.has(3), false, "too far ahead");
  assert.deepEqual(m.get(4), [{ at: from - 30, until: null, left: 0, width: 0 }], "just gone by");
  assert.equal(m.has(5), false, "long gone");
});

test("announcements and slides", () => {
  const named = (act: ScheduleAct) => [actLabel(act), eventName({ ...blank(), act })];
  assert.deepEqual(named({ kind: "announce", text: "Розыгрыш призов", file: null }), ["Анонс", "Розыгрыш призов"]);
  assert.deepEqual(named({ kind: "announce", text: "", file: "/voice/Встреча гостей.wav" }), ["Анонс", "Встреча гостей"]);
  assert.deepEqual(named({ kind: "announce", text: "Моя фраза", file: "/voice/1.wav" }), ["Анонс", "Моя фраза"], "the file's label first");
  assert.deepEqual(named({ kind: "slides" }), ["Слайды", "Показать слайды"]);
  assert.equal(describe({ ...blank(), act: { kind: "slides" }, stop: { kind: "for", secs: 600 } }), "через 5 мин · на 10 мин");
});

test("an act can be saved once there is something to do", () => {
  const kinds: ScheduleAct["kind"][] = ["track", "text", "script", "announce", "slides"];
  assert.deepEqual(kinds.filter((k) => actReady(emptyAct(k))), ["slides"]);
  for (const k of kinds) assert.equal(emptyAct(k).kind, k);
  assert.equal(actReady({ kind: "announce", text: " ", file: null }), false);
  assert.equal(actReady({ kind: "announce", text: "Привет", file: null }), true);
  assert.equal(actReady({ kind: "announce", text: "", file: "/voice/1.wav" }), true);
  // An announcement is over when it has been said: nothing to stop.
  assert.deepEqual(kinds.filter((k) => endsItself(emptyAct(k))), ["announce"]);
});
