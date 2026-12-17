// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  addAnchor,
  beatAt as beatOf,
  bpmAt,
  clearAnchors,
  downbeatAt,
  isFloating,
  MAX_ANCHORS,
  normalize,
  removeAnchor,
  scaleBpm,
  shiftDownbeat,
  shiftGrid,
  Tapper,
  tempoRange,
  timeOf,
  validGrid,
  withBpm,
  type Grid,
} from "./grid.ts";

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

/** A grid from an edit that must have worked. */
function ok(g: Grid | string | null): Grid {
  assert.ok(g && typeof g !== "string", String(g));
  return g as Grid;
}

test("anchors make a floating grid", () => {
  const g = { bpm: 120, firstBeat: 0.5 };
  // The drummer is 0.2 s late by beat 64: pin it there.
  const late = timeOf(g, 64) + 0.2;
  const f = ok(addAnchor(g, late));
  assert.ok(isFloating(f));
  assert.deepEqual(f.anchors, [
    [0, 0.5],
    [64, late],
  ]);
  close(f.firstBeat, 0.5);
  close(beatOf(f, late), 64);
  close(timeOf(f, 32), 0.5 + (late - 0.5) / 2);
  close(bpmAt(f, 10), (64 / (late - 0.5)) * 60);
  close(bpmAt(f, late + 1), 120, 1e-9);
  // After the last anchor: on at the track's tempo.
  close(timeOf(f, 72), late + 4);
  const [lo, hi] = tempoRange(f);
  assert.ok(lo < 120 && hi === 120);
  // A second anchor further on; the first one stays put.
  const g2 = ok(addAnchor(f, timeOf(f, 128) - 0.1));
  assert.equal(g2.anchors?.length, 3);
  close(timeOf(g2, 64), late);
  // Pinning a beat that already has an anchor moves it.
  const moved = ok(addAnchor(g2, late + 0.05));
  assert.equal(moved.anchors?.length, 3);
  close(timeOf(moved, 64), late + 0.05);
});

test("anchors cannot cross or pile up", () => {
  // Halved, a grid's anchors can fall between beats: at 1 s sits beat 1.5,
  // and pinning beat 2 there would put two anchors on one moment.
  const halved: Grid = { bpm: 90, firstBeat: 0, anchors: [[0, 0], [1.5, 1], [3, 2]] };
  assert.equal(typeof addAnchor(halved, 1), "string");
  let g: Grid = { bpm: 120, firstBeat: 0 };
  for (let i = 1; i <= MAX_ANCHORS + 1; i++) {
    const r = addAnchor(g, i * 10 + 0.01);
    if (i < MAX_ANCHORS) g = ok(r);
    else assert.equal(typeof r, "string", `anchor ${i + 1}`);
  }
  assert.equal(g.anchors?.length, MAX_ANCHORS);
  assert.ok(validGrid(g));
  // One beat in 0.16 s: 375 BPM.
  assert.equal(typeof addAnchor({ bpm: 200, firstBeat: 0, anchors: [[0, 0], [1, 0.3]] }, 0.16), "string");
});

test("one anchor on a constant grid moves it; removing anchors goes back", () => {
  const g = { bpm: 120, firstBeat: 0.5 };
  const one = ok(addAnchor(g, 0.55));
  assert.ok(!isFloating(one));
  close(one.firstBeat, 0.55);
  const f = ok(addAnchor(ok(addAnchor(g, 16.7)), 40.3));
  assert.equal(f.anchors?.length, 3);
  const two = ok(removeAnchor(f, 17));
  assert.deepEqual(
    two.anchors?.map((p) => p[0]),
    [0, 79],
  );
  const none = ok(removeAnchor(two, 40));
  assert.ok(!isFloating(none));
  close(timeOf(none, 0), 0.5);
  assert.equal(removeAnchor(none, 0), null);
  // Clearing keeps the beat at the playhead.
  const c = clearAnchors(f, 30);
  assert.ok(!isFloating(c));
  const n = Math.round(beatOf(f, 30));
  close(beatOf(c, timeOf(f, n)) % 4, ((n % 4) + 4) % 4, 1e-6);
});

test("grid edits keep the anchors", () => {
  const f = ok(addAnchor(ok(addAnchor({ bpm: 100, firstBeat: 0.2 }, 19.5)), 39.0));
  const t = timeOf(f, 37);
  // Nudge: every beat moves.
  const s = shiftGrid(f, 0.01);
  close(timeOf(s, 37), t + 0.01);
  // Bar: the same beats, numbered one on.
  const b = shiftDownbeat(f, 1);
  close(beatOf(b, t), 36);
  close(bpmAt(b, 5), bpmAt(f, 5));
  // 1 here: the beat nearest the playhead opens a bar.
  const d = downbeatAt(f, t + 0.02);
  close(beatOf(d, t) % 4, 0, 1e-9);
  // Double tempo: twice the beats, bars where they were.
  const x2 = scaleBpm(f, 2);
  close(timeOf(x2, 74), t);
  close(bpmAt(x2, 5), bpmAt(f, 5) * 2);
  assert.equal(x2.bpm, 200);
  // The track's tempo outside the anchors.
  const w = withBpm(f, 102, 0);
  assert.equal(w.bpm, 102);
  assert.deepEqual(w.anchors, f.anchors);
});
