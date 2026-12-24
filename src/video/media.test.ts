// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { DeckMedia } from "../lib/types.ts";
import { parseLrc } from "./lrc.ts";
import { filmFailure, mediaStep, takeNews } from "./media.ts";

const film: DeckMedia = { trackId: 7, path: "/clip.mp4", title: "Song", artist: "Ann", video: true, cdg: null, lyrics: "[00:01]la", cover: false, singer: null };
const step = (change: Partial<DeckMedia>) => mediaStep(film, { ...film, ...change });
const same = { kind: "update", lyrics: false, cover: false, title: false, singer: false };

test("a repeat for the same track updates what changed and leaves the film alone", () => {
  assert.deepEqual(step({}), same);
  assert.deepEqual(step({ lyrics: "[00:01]lo" }), { ...same, lyrics: true });
  assert.deepEqual(step({ lyrics: null }), { ...same, lyrics: true }, "the lyrics were taken away");
  assert.deepEqual(step({ cover: true }), { ...same, cover: true });
  assert.deepEqual(step({ title: "Song (live)" }), { ...same, title: true });
  assert.deepEqual(step({ singer: "Аня" }), { ...same, title: true, singer: true });
  assert.deepEqual(mediaStep({ ...film, singer: "Аня" }, film), { ...same, title: true }, "nobody sings any more: no card for that");
});

test("another track or another picture is opened anew", () => {
  assert.deepEqual(step({ trackId: 8 }), { kind: "open" }, "the same file loaded again");
  assert.deepEqual(step({ path: "/other.mp4" }), { kind: "open" });
  assert.deepEqual(step({ video: false }), { kind: "open" });
  assert.deepEqual(step({ cdg: "/clip.cdg" }), { kind: "open" });
});

test("the singer reads the new words of the same song", () => {
  const song = { media: film, lines: parseLrc(film.lyrics!) };
  const { lines } = song;
  // Somebody sings it now: the name changes, the words stay as drawn.
  const sung = { ...film, singer: "Аня" };
  assert.equal(takeNews(song, sung), true);
  assert.equal(song.media, sung);
  assert.equal(song.lines, lines, "the same lines, not a copy");
  // Edited or censored.
  assert.equal(takeNews(song, { ...sung, lyrics: "[00:01]***\n[00:05]lo" }), true);
  assert.deepEqual(song.lines.map((l) => l.text), ["***", "lo"]);
  assert.equal(takeNews(song, { ...sung, lyrics: null }), true);
  assert.deepEqual(song.lines, []);
  // Another song: nothing of it is taken into this one.
  const was = song.media;
  assert.equal(takeNews(song, { ...film, trackId: 8 }), false);
  assert.equal(song.media, was);
});

test("a film without a picture says why", () => {
  assert.equal(filmFailure(0, "/a/Clip.MKV", "Clip", 4, true), "Дека A: macOS не показывает картинку из MKV — играет только звук. Сохраните ролик в MP4 или WebM");
  assert.equal(filmFailure(1, "/a/clip.mkv", "Clip", 4, false), "деке B: видео не открылось (кодек не поддерживается системой) — Clip");
  assert.equal(filmFailure(2, "/a/clip.webm", "Clip", 3, true), "деке C: видео не открылось (ошибка 3) — Clip");
  assert.equal(filmFailure(3, "/a/mkv.mp4", "Clip", undefined, true), "деке D: видео не открылось — Clip");
});
