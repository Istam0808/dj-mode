import assert from "node:assert/strict";
import { test } from "node:test";
import { formatClock, formatPoint, parseTime, tracksLabel } from "./format.ts";

test("points are shown and read back to the millisecond", () => {
  assert.equal(formatPoint(83.4567), "1:23.457");
  assert.equal(formatPoint(0), "0:00.000");
  assert.equal(formatPoint(59.9996), "1:00.000");
  assert.equal(formatPoint(-3), "0:00.000");
  for (const t of [0, 1.5, 61.25, 3599.999]) assert.equal(parseTime(formatPoint(t)), t);
});

test("times are read the way people type them", () => {
  assert.equal(parseTime("1:23"), 83);
  assert.equal(parseTime(" 83,5 "), 83.5);
  assert.equal(parseTime("12."), 12);
  assert.equal(parseTime("0:05.25"), 5.25);
  for (const bad of ["", "1:75", "a", "-3", "1:2:3", "1:"]) assert.equal(parseTime(bad), null, bad);
});

test("track counts read right in Russian", () => {
  const cases: [number, string][] = [[1, "1 трек"], [2, "2 трека"], [5, "5 треков"], [11, "11 треков"], [12, "12 треков"], [21, "21 трек"], [22, "22 трека"], [111, "111 треков"], [0, "0 треков"]];
  for (const [n, s] of cases) assert.equal(tracksLabel(n), s);
});

test("the clock: 24 or 12 hours whatever the system does", () => {
  const night = new Date(2026, 0, 1, 0, 5);
  const day = new Date(2026, 0, 1, 15, 7);
  assert.equal(formatClock(night, "24"), "00:05");
  assert.equal(formatClock(day, "24"), "15:07");
  assert.match(formatClock(night, "12"), /12:05/);
  assert.match(formatClock(day, "12"), /0?3:07/);
  assert.equal(formatClock(day, "system"), day.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }));
});
