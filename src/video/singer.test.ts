// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { DeckMedia, DeckSnapshot, KaraokeEntry, KaraokeState } from "../lib/types.ts";
import { parseLrc } from "./lrc.ts";
import { clock, lineDone, lyricView, singerDeck } from "./singer.ts";

const deck = (o: Partial<DeckSnapshot>) => ({ loaded: true, playing: false, outGain: 0, ...o }) as DeckSnapshot;
const media = (o: Partial<DeckMedia>) => ({ path: "/s.mp3", trackId: 1, title: "", artist: "", video: false, cdg: null, lyrics: null, cover: false, singer: null, ...o }) as DeckMedia;
const entry = { id: 1, singer: "Аня", path: "/s.mp3", key: 0, title: "Song", artist: "" } as KaraokeEntry;
const karaoke = (deck: number | null): KaraokeState => ({ settings: { background: true }, queue: [], now: { deck, entry, starting: false }, sung: [] });

test("the singer's screen follows the singer, else the deck heard with lyrics", () => {
  const decks = [deck({ playing: true, outGain: 1 }), deck({ playing: true, outGain: 0.6 }), deck({ loaded: false }), deck({ loaded: false })];
  const lyrics = media({ lyrics: "[00:01]la" });
  // A plays without lyrics; B has them.
  assert.equal(singerDeck(decks, [media({}), lyrics, null, null], null), 1);
  // CD+G counts too, and the louder deck wins.
  assert.equal(singerDeck(decks, [media({ cdg: "/s.cdg" }), lyrics, null, null], null), 0);
  // A deck with its fader down, or standing still, is not followed.
  decks[1] = deck({ playing: true, outGain: 0 });
  assert.equal(singerDeck(decks, [media({}), lyrics, null, null], null), null);
  decks[1] = deck({ playing: false, outGain: 1 });
  assert.equal(singerDeck(decks, [media({}), lyrics, null, null], null), null);
  // The karaoke singer's deck, even before it is heard.
  assert.equal(singerDeck(decks, [media({}), lyrics, null, null], karaoke(1)), 1);
  // Still loading (no deck yet): the deck heard.
  assert.equal(singerDeck(decks, [media({ cdg: "/s.cdg" }), lyrics, null, null], karaoke(null)), 0);
});

test("a line is sung out by its words, its length or the next line", () => {
  const [a, b, c, gap, d] = parseLrc("[00:10.00]Short\n[00:12.00]A line with <00:13.00>words <00:14.00>in it\n[00:40.00]Then a long one with no word times at all\n[01:10.00]\n[01:30.00]End");
  assert.equal(lineDone(a), 12, "the next line comes first");
  assert.equal(lineDone(b), 15.5, "a second and a half after the last word");
  assert.equal(lineDone(c), 40 + 2 + c.text.length * 0.15, "by its length");
  assert.equal(lineDone(gap), 70, "an empty line is a pause");
  assert.equal(lineDone(d), 93, "the last line: three seconds at least");
});

test("what the singer sees: the line, the next ones, the pauses", () => {
  const lines = parseLrc("[00:12.00]One\n[00:14.00]Two\n[00:16.00]Three\n[00:40.00]Four\n[00:42.00]\n[00:43.00]Five");
  // The intro: a long pause, counted down.
  let v = lyricView(lines, 2);
  assert.deepEqual([v.cur, v.prev, v.next, v.wait, v.pause, v.intro], [-1, -1, [0, 1, 2], 10, 12, true]);
  // A line comes up a little early, nothing sung yet.
  v = lyricView(lines, 11.9);
  assert.deepEqual([v.cur, v.part, v.next], [0, 0, [1, 2, 3]]);
  // Half way through "Two".
  v = lyricView(lines, 15);
  assert.deepEqual([v.cur, v.prev, v.next], [1, 0, [2, 3, 5]]);
  assert.ok(v.part > 0.4 && v.part < 0.6, `part ${v.part}`);
  // After "Three": a long pause before "Four".
  v = lyricView(lines, 30);
  assert.deepEqual([v.cur, v.prev, v.next, v.wait, v.intro], [-1, 2, [3, 5], 10, false]);
  assert.equal(v.pause, 40 - 19);
  // The empty line ends "Four"; "Five" follows a second later: no count.
  v = lyricView(lines, 42.5);
  assert.deepEqual([v.cur, v.prev, v.next, v.wait], [-1, 3, [5], null]);
  // After the end.
  v = lyricView(lines, 60);
  assert.deepEqual([v.cur, v.prev, v.next, v.wait], [-1, 5, [], null]);
  // No lyrics at all.
  assert.deepEqual(lyricView([], 5), { cur: -1, part: 0, prev: -1, next: [], wait: null, pause: 0, intro: true });
  assert.equal(clock(151.9), "2:31");
  assert.equal(clock(-3), "0:00");
});
