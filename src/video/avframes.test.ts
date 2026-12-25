// Run with `npm test`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { clockOffset, codecs, pack, Pacer } from "./avframes.ts";

test("pictures are packed as the app reads them", () => {
  const bytes = pack([
    { at: 0, key: false, config: true, data: new Uint8Array([1, 0x4d, 0, 0x1f]) },
    { at: 1234.5, key: true, config: false, data: new Uint8Array([0, 0, 0, 1, 0x65]) },
    { at: 1267.75, key: false, config: false, data: new Uint8Array([]) },
  ]);
  // (The same bytes are read in src-tauri/src/avout.rs.)
  // prettier-ignore
  assert.deepEqual([...bytes], [
    4, 0, 0, 0,  2,  0, 0, 0, 0, 0, 0, 0, 0,  1, 0x4d, 0, 0x1f,
    5, 0, 0, 0,  1,  0, 0, 0, 0, 0, 0x4a, 0x93, 0x40,  0, 0, 0, 1, 0x65,
    0, 0, 0, 0,  0,  0, 0, 0, 0, 0, 0xcf, 0x93, 0x40,
  ]);
  assert.equal(pack([]).length, 0);
  // Out of a larger buffer: only its own part.
  const part = new Uint8Array([9, 9, 7, 8, 9]).subarray(2, 4);
  assert.deepEqual([...pack([{ at: 0, key: true, config: false, data: part }]).slice(-2)], [7, 8]);
});

/** Times taken out of a screen of `hz` in `secs`; `round`: the clock's ms. */
function taken(hz: number, secs: number, round = false) {
  const p = new Pacer(30);
  const out: number[] = [];
  for (let i = 0; i < hz * secs; i++) {
    const t = 5000.4 + (i * 1000) / hz;
    if (p.due(round ? Math.round(t) : t)) out.push(t);
  }
  return out;
}

test("30 frames a second out of any screen, without drift", () => {
  for (const hz of [30, 50, 59.94, 60, 75, 90, 120, 144]) {
    for (const round of [false, true]) {
      const t = taken(hz, 600, round);
      assert.ok(Math.abs(t.length - 18000) <= 2, `${hz} Hz: ${t.length} in ten minutes`);
      // Where the screen allows it, evenly.
      const most = Math.max(...t.slice(1).map((x, i) => x - t[i]));
      assert.ok(most <= 1000 / 30 + 1000 / hz + 0.1, `${hz} Hz: a gap of ${most}`);
    }
  }
  assert.deepEqual(taken(60, 0.2, true).map((t) => Math.round(t - 5000.4)), [0, 33, 67, 100, 133, 167]);
});

test("a slower screen gives what it has", () => {
  assert.equal(taken(24, 10).length, 240);
});

test("after a gap it goes on, and does not catch up", () => {
  const p = new Pacer(30);
  assert.equal(p.due(0), true);
  assert.equal(p.due(2000), true);
  assert.equal(p.due(2010), false);
  assert.equal(p.due(2017), false);
  assert.equal(p.due(2033), true);
});

test("the level of H.264 goes by the height", () => {
  assert.deepEqual(codecs(720), ["avc1.4d001f", "avc1.42001f", "avc1.64001f"]);
  assert.deepEqual(codecs(1080), ["avc1.4d0028", "avc1.420028", "avc1.640028"]);
});

test("the app's clock by the answer that came fastest", () => {
  const pings = [
    { sent: 100, got: 140, server: 5120 + 15 },
    { sent: 200, got: 202, server: 5201 },
    { sent: 300, got: 390, server: 5390 },
  ];
  assert.equal(clockOffset(pings), 5000);
  assert.equal(clockOffset([]), 0);
});
