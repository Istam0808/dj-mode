// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { downbeatAt, normalize, scaleBpm, shiftDownbeat, shiftGrid, Tapper, withBpm, type Grid } from "./grid.ts";

const close = (a: number, b: number, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} ≠ ${b}`);
const beatAt = (g: Grid, n: number) => g.firstBeat + (n * 60) / g.bpm;
/** Is `t` a beat of `g`, and which place in the bar does it have? */
function place(g: Grid, t: number) {
  const n = (t - g.firstBeat) / (60 / g.bpm);
  close(n, Math.round(n), 1e-6);
  return ((Math.round(n) % 4) + 4) % 4;
}

test("normalize keeps beats and bars", () => {
  const g = { bpm: 120, firstBeat: -3.3 };
  const n = normalize(g);
  assert.ok(n.firstBeat >= 0 && n.firstBeat < 2);
  close(n.firstBeat, 0.7);
  assert.equal(place(n, beatAt(g, 7)), 3);
});

test("new tempo keeps the beat near the anchor in place", () => {
  const g = { bpm: 128, firstBeat: 0.12 };
  const anchor = beatAt(g, 201) + 0.05; // near beat 201, the 2nd of its bar
  const h = withBpm(g, 127.5, anchor);
  assert.equal(h.bpm, 127.5);
  assert.equal(place(h, beatAt(g, 201)), 1);
});

test("half and double tempo keep the bars", () => {
  const g = { bpm: 140, firstBeat: 0.3 };
  const half = scaleBpm(g, 0.5);
  const double = scaleBpm(g, 2);
  close(half.bpm, 70);
  close(double.bpm, 280);
  for (const bar of [0, 5, 40]) {
    const t = beatAt(g, bar * 4);
    assert.equal(place(double, t), 0);
    // Half tempo: bars twice as long, so every other bar start is a downbeat.
    if (bar % 2 === 0) assert.equal(place(half, t), 0);
  }
});

test("shifting the grid and the downbeat", () => {
  const g = { bpm: 120, firstBeat: 0.5 };
  close(shiftGrid(g, 0.005).firstBeat, 0.505);
  close(shiftGrid(g, -0.6).firstBeat, 1.9);
  const d = shiftDownbeat(g, 1);
  close(d.firstBeat, 1.0);
  assert.equal(place(d, 1.0), 0);
  close(downbeatAt(g, 10.25).firstBeat, 0.25);
});

test("tapping finds the tempo and a beat", () => {
  const t = new Tapper();
  const len = 60 / 124;
  const jitter = [0.004, -0.003, 0.002, -0.004, 0.003, 0, -0.002, 0.001];
  let r = null;
  jitter.forEach((j, i) => {
    r = t.tap(10 + i * len + j, "track");
    if (i < 3) assert.equal(r, null);
  });
  assert.ok(r);
  const { bpm, first } = r as { bpm: number; first: number };
  close(bpm, 124, 0.2);
  close(first, 10 + 7 * len, 0.004);
});

test("a pause or another clock starts the taps over", () => {
  const t = new Tapper();
  for (let i = 0; i < 4; i++) t.tap(i * 0.5, "track");
  assert.equal(t.count, 4);
  t.tap(5, "track");
  assert.equal(t.count, 1);
  t.tap(5.5, "wall");
  assert.equal(t.count, 1);
});
