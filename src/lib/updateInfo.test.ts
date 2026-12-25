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
  const quiet = { playing: false, recording: false, video: false, live: false };
  assert.equal(waitReason(quiet), null);
  assert.match(waitReason({ ...quiet, playing: true, recording: true })!, /Играет/);
  assert.match(waitReason({ ...quiet, recording: true })!, /запись микса/);
  assert.match(waitReason({ ...quiet, video: true })!, /запись видео/);
  assert.match(waitReason({ ...quiet, live: true })!, /трансляция/);
});

test("what is new: short, without trailers", () => {
  assert.deepEqual(shortNotes(null), []);
  assert.deepEqual(shortNotes("Karaoke censoring\n\n- stars on screen\n\nCo-Authored-By: Someone <x@y>"), ["Karaoke censoring", "- stars on screen"]);
  assert.deepEqual(shortNotes("a\nb\nc", 2), ["a", "b", "…"]);
});
