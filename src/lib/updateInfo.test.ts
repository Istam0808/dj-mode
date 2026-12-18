import { test } from "node:test";
import assert from "node:assert/strict";
import { percent, shortNotes, waitReason } from "./updateInfo.ts";

test("download share", () => {
  assert.equal(percent(0, null), null);
  assert.equal(percent(5, 0), null);
  assert.equal(percent(512, 1024), 50);
  assert.equal(percent(2000, 1024), 100);
});

test("the app restarts only when nothing would stop", () => {
  assert.equal(waitReason({ playing: false, recording: false, live: false }), null);
  assert.match(waitReason({ playing: true, recording: true, live: false })!, /Играет/);
  assert.match(waitReason({ playing: false, recording: true, live: false })!, /запись/);
  assert.match(waitReason({ playing: false, recording: false, live: true })!, /трансляция/);
});

test("what is new: short, without trailers", () => {
  assert.deepEqual(shortNotes(null), []);
  assert.deepEqual(shortNotes("Karaoke censoring\n\n- stars on screen\n\nCo-Authored-By: Someone <x@y>"), ["Karaoke censoring", "- stars on screen"]);
  assert.deepEqual(shortNotes("a\nb\nc", 2), ["a", "b", "…"]);
});
