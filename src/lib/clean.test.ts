import { test } from "node:test";
import assert from "node:assert/strict";
import { beatBefore, beats, describe, editAt, labelFor, lengthAfter, make, moved, nearestBeat, type Edit, type Grid } from "./clean.ts";

const grid: Grid = [120, 0.25]; // a beat every 0.5 s from 0.25 s

test("beats", () => {
  assert.equal(nearestBeat(1.1, grid), 1.25);
  assert.equal(beatBefore(1.2, grid), 0.75);
  assert.equal(beatBefore(1.25, grid), 1.25);
  assert.equal(nearestBeat(1.1, null), 1.1);
  assert.deepEqual([1, 2, 5, 11, 21, 22].map(beats), ["1 доля", "2 доли", "5 долей", "11 долей", "21 доля", "22 доли"]);
  assert.equal(beats(0.5), "0.5 доли");
});

test("new edits keep clear of the others", () => {
  const cut: Edit = { start: 10, end: 12, kind: "cut" };
  // The tool's own length: a beat for censoring, four for the rest.
  assert.deepEqual(make("censor", 5.25, null, [], grid, 100), { start: 5.25, end: 5.75, kind: "censor", how: "reverse" });
  assert.deepEqual(make("repeat", 4.25, null, [], grid, 100), { start: 4.25, end: 6.25, kind: "repeat", times: 2 });
  // Up to the next edit, not into it; nothing from inside one.
  assert.deepEqual(make("cut", 9, null, [cut], grid, 100), { start: 9, end: 10, kind: "cut" });
  assert.equal(make("cut", 11, null, [cut], grid, 100), null);
  // Dragged backwards; and not past the end.
  assert.deepEqual(make("cut", 3, 1, [], grid, 100), { start: 1, end: 3, kind: "cut" });
  assert.deepEqual(make("cut", 99, null, [], grid, 100), { start: 99, end: 100, kind: "cut" });
  assert.equal(editAt([cut], 11), 0);
  assert.equal(editAt([cut], 12), -1);
  // Moving one onto another is refused.
  const two: Edit[] = [cut, { start: 20, end: 21, kind: "cut" }];
  assert.equal(moved(two, 1, 11, 13, 100), null);
  assert.deepEqual(moved(two, 1, 13, 14, 100)?.[1], { start: 13, end: 14, kind: "cut" });
});

test("length after the edits, and the new track's label", () => {
  const edits: Edit[] = [
    { start: 10, end: 12, kind: "cut" },
    { start: 20, end: 24, kind: "repeat", times: 3 },
    { start: 30, end: 30.5, kind: "censor", how: "voice" },
  ];
  assert.equal(lengthAfter(edits, 200), 200 - 2 + 8);
  assert.equal(labelFor(edits), "Edit");
  assert.equal(labelFor([edits[2]]), "Clean");
  assert.equal(labelFor([edits[1], edits[2]]), "Extended");
  assert.equal(describe(edits[1], grid), "Повторить 8 долей ×3");
  assert.equal(describe(edits[2], grid), "Цензура 1 доля: без голоса");
  assert.equal(describe(edits[0], null), "Вырезать 2.00 с");
});
