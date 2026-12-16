// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { applyRule, decades, duplicates, genres, matches, parseRule, smartTracks, type Rule } from "./filters.ts";
import type { LibraryTrack } from "./types.ts";

const NOW = 1_800_000_000;
const DAY = 86400;

function track(over: Partial<LibraryTrack>): LibraryTrack {
  return {
    path: "/m/x.mp3",
    title: "",
    artist: "",
    album: "",
    genre: "",
    year: null,
    duration: 300,
    bpm: null,
    key: null,
    camelot: null,
    folder: "/m",
    added: NOW - 100 * DAY,
    analyzed: true,
    rating: 0,
    color: null,
    comment: "",
    plays: 0,
    lastPlayed: null,
    ...over,
  };
}

const lib = [
  track({ path: "/a", title: "Night Drive", artist: "Kora", genre: "Deep House", bpm: 122, camelot: "8A", year: 2019, plays: 3, lastPlayed: NOW - 2 * DAY, added: NOW - 1 * DAY }),
  track({ path: "/b", title: "Sunrise", artist: "Lumen", genre: "Techno", bpm: 130, camelot: "9A", year: 1998, plays: 1, lastPlayed: NOW - 40 * DAY }),
  track({ path: "/c", title: "Night Drive (Original Mix)", artist: "KORA", genre: "deep house", bpm: 121.6, camelot: "3B", year: 2021, analyzed: false }),
  track({ path: "/d", title: "Glass", artist: "Ode", genre: "", bpm: null, duration: 95 }),
];
const paths = (ts: LibraryTrack[]) => ts.map((t) => t.path);

test("text, number, days, key and flag conditions", () => {
  const m = (c: Parameters<typeof matches>[1]) => paths(lib.filter((t) => matches(t, c, NOW)));
  assert.deepEqual(m({ field: "genre", op: "contains", value: "HOUSE" }), ["/a", "/c"]);
  assert.deepEqual(m({ field: "genre", op: "empty" }), ["/d"]);
  assert.deepEqual(m({ field: "title", op: "startsWith", value: "night" }), ["/a", "/c"]);
  assert.deepEqual(m({ field: "bpm", op: "eq", value: "122" }), ["/a", "/c"], "BPM within half a beat");
  assert.deepEqual(m({ field: "bpm", op: "between", value: "125", value2: "135" }), ["/b"]);
  assert.deepEqual(m({ field: "bpm", op: "empty" }), ["/d"]);
  assert.deepEqual(m({ field: "duration", op: "lt", value: "2" }), ["/d"], "minutes");
  assert.deepEqual(m({ field: "year", op: "lt", value: "2000" }), ["/b"]);
  assert.deepEqual(m({ field: "lastPlayed", op: "within", value: "7" }), ["/a"]);
  assert.deepEqual(m({ field: "lastPlayed", op: "notWithin", value: "7" }), ["/b", "/c", "/d"]);
  assert.deepEqual(m({ field: "lastPlayed", op: "never" }), ["/c", "/d"]);
  assert.deepEqual(m({ field: "added", op: "within", value: "3" }), ["/a"]);
  assert.deepEqual(m({ field: "key", op: "compatible", value: "8a" }), ["/a", "/b"]);
  assert.deepEqual(m({ field: "key", op: "is", value: "3B" }), ["/c"]);
  assert.deepEqual(m({ field: "analyzed", op: "no" }), ["/c"]);
});

test("rules: all / any, order and limit", () => {
  const rule: Rule = {
    match: "all",
    conditions: [
      { field: "genre", op: "contains", value: "house" },
      { field: "bpm", op: "gt", value: "121.8" },
    ],
  };
  assert.deepEqual(paths(applyRule(lib, rule, NOW)), ["/a"]);
  assert.deepEqual(paths(applyRule(lib, { ...rule, match: "any" }, NOW)), ["/a", "/b", "/c"]);
  assert.deepEqual(paths(applyRule(lib, { match: "all", conditions: [], order: "plays", limit: 2 }, NOW)), ["/a", "/b"]);
  assert.deepEqual(paths(applyRule(lib, { match: "all", conditions: [{ field: "nonsense", op: "is" }] }, NOW)), paths(lib));
});

test("stored rules are read back, junk is not", () => {
  const r = parseRule('{"match":"any","conditions":[{"field":"bpm","op":"gt","value":"120"}],"limit":10}');
  assert.equal(r?.match, "any");
  assert.equal(r?.limit, 10);
  assert.equal(parseRule("{oops"), null);
  assert.equal(parseRule('{"match":"all"}'), null);
  assert.equal(parseRule(null), null);
});

test("built-in folders", () => {
  const ctx = { now: NOW, ref: { bpm: 124, camelot: "8A" } };
  assert.deepEqual(paths(smartTracks("compatible", lib, ctx)), ["/a"], "BPM ±4 and a compatible key");
  assert.deepEqual(paths(smartTracks("compatible", lib, { now: NOW, ref: null })), []);
  assert.deepEqual(paths(smartTracks("lastPlayed", lib, ctx)), ["/a", "/b"]);
  assert.deepEqual(paths(smartTracks("mostPlayed", lib, ctx)), ["/a", "/b"]);
  assert.deepEqual(paths(smartTracks("neverPlayed", lib, ctx)), ["/c", "/d"]);
  assert.deepEqual(paths(smartTracks("recent", lib, ctx))[0], "/a");
  assert.deepEqual(paths(duplicates(lib)), ["/a", "/c"], "same artist and title, ignoring case and (Original Mix)");
  assert.deepEqual(genres(lib), [
    { name: "Deep House", count: 2 },
    { name: "Techno", count: 1 },
  ]);
  assert.deepEqual(paths(smartTracks("genre:deep house", lib, ctx)), ["/a", "/c"]);
  assert.deepEqual(decades(lib), [
    { decade: 2020, count: 1 },
    { decade: 2010, count: 1 },
    { decade: 1990, count: 1 },
  ]);
  assert.deepEqual(paths(smartTracks("decade:1990", lib, ctx)), ["/b"]);
});
