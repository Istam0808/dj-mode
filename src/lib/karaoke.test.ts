// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { findSongs, keyLabel, songOf } from "./karaoke.ts";
import type { LibraryTrack } from "./types.ts";

const track = (path: string, title: string, artist: string, album = ""): LibraryTrack => ({ path, title, artist, album }) as LibraryTrack;

test("the song search wants every word and puts karaoke archives first", () => {
  const tracks = [
    track("/m/Queen - Bohemian Rhapsody.mp3", "Bohemian Rhapsody", "Queen", "A Night at the Opera"),
    track("/k/Queen - Bohemian Rhapsody.zip", "Bohemian Rhapsody", "Queen"),
    track("/k/Queen - Somebody to Love.ZIP", "Somebody to Love", "Queen"),
    track("/m/ABBA - Waterloo.mp3", "Waterloo", "ABBA"),
  ];
  assert.deepEqual(
    findSongs(tracks, "queen").map((t) => t.path),
    ["/k/Queen - Bohemian Rhapsody.zip", "/k/Queen - Somebody to Love.ZIP", "/m/Queen - Bohemian Rhapsody.mp3"],
  );
  assert.deepEqual(
    findSongs(tracks, "  RHAPSODY queen ").map((t) => t.path),
    ["/k/Queen - Bohemian Rhapsody.zip", "/m/Queen - Bohemian Rhapsody.mp3"],
  );
  assert.equal(findSongs(tracks, "opera").length, 1, "the album counts too");
  assert.deepEqual(findSongs(tracks, "   "), [], "nothing typed, nothing offered");
  assert.equal(findSongs(tracks, "queen", 2).length, 2);
  assert.equal(findSongs([track("/k/a.zip", "С днём рождения", "Барбарики")], "с днем").length, 1, "ё and е are one letter");
});

test("a song's name comes from the library, else from the file", () => {
  const byPath = new Map([["/k/a.zip", track("/k/a.zip", "Song", "Singer")]]);
  assert.deepEqual(songOf("/k/a.zip", byPath), { title: "Song", artist: "Singer" });
  assert.deepEqual(songOf("C:\\Karaoke\\Other Song.zip", byPath), { title: "Other Song", artist: "" });
  assert.deepEqual([keyLabel(2), keyLabel(-3), keyLabel(0)], ["+2", "−3", "0"]);
});
