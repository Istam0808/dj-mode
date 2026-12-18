import { test } from "node:test";
import assert from "node:assert/strict";
import { heardBpm, scoreGrade, shiftLabel } from "./suggest.ts";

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
