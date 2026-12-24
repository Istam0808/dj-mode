import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { coverCrop, episodeLine, episodeNumber, inFolder, languages, missingText, sameShow, tooLong, trackLine } from "./podcastInfo.ts";

const track = (secs: number, artist: string, title: string) => ({ secs, artist, title });
const episode = {
  guid: "g",
  number: 3,
  title: "Третий",
  description: "",
  tracklist: true,
  date: "2026-12-24T18:30:00Z",
  secs: 3723,
  bytes: 87_000_000,
  file: "episodes/003-2026-12-24.mp3",
  tracks: [track(0, "Ann", "One"), track(185, "", "Two")],
};

test("a cover is the middle of the picture, 1400 to 3000 across", () => {
  assert.deepEqual(coverCrop(4000, 2000), { x: 1000, y: 0, side: 2000, size: 2000, small: false });
  assert.deepEqual(coverCrop(1400, 1401), { x: 0, y: 0, side: 1400, size: 1400, small: false });
  assert.deepEqual(coverCrop(5000, 6000), { x: 0, y: 500, side: 5000, size: 3000, small: false });
  assert.deepEqual(coverCrop(300, 200), { x: 50, y: 0, side: 200, size: 1400, small: true });
  // A drawing without a size, a broken file.
  for (const [w, h] of [[0, 0], [100, 0], [NaN, 5]]) assert.equal(coverCrop(w, h), null);
});

test("what the feed waits for", () => {
  assert.equal(missingText([]), "");
  assert.equal(missingText(["address"]), "Укажите адрес папки в интернете — без него feed.xml не собрать");
  assert.equal(missingText(["title"]), "Для feed.xml ещё нужно добавить: название");
  assert.equal(missingText(["cover"]), "Для feed.xml ещё нужно добавить: обложку");
  assert.equal(missingText(["title", "cover", "address"]), "Для feed.xml ещё нужно добавить: название, обложку, адрес папки в интернете");
});

test("text about the podcast that is not saved yet", () => {
  const show = { title: "Ночь", author: "", description: "", language: "ru", address: "", explicit: false, cover: false };
  assert.ok(sameShow(show, { ...show, cover: true }), "the cover is kept at once");
  for (const change of [{ title: "Ночь " }, { author: "Ann" }, { description: "x" }, { language: "en" }, { address: "https://example.com/" }, { explicit: true }]) {
    assert.ok(!sameShow(show, { ...show, ...change }), JSON.stringify(change));
  }
});

// The window does not load here, so this reads it.
test("leaving a form with new text asks first", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const panel = read("../components/PodcastPanel.tsx");
  for (const part of ["useKeepText(typed != null)", "useKeepText(!busy && (number !==", "leaveText(back)", "leaveText(close)"]) assert.ok(panel.includes(part), part);
  assert.ok(read("./podcast.ts").includes("leaveText(() => usePodcast.setState({ draft }))"));
});

test("an episode in a line", () => {
  assert.equal(episodeLine(episode, "UTC").replace(/\s/g, " "), "24 декабря 2026 г. · 1:02:03 · 87 МБ · 2 трека");
  assert.equal(episodeLine({ ...episode, tracklist: false, bytes: 0, secs: 61 }, "UTC").replace(/\s/g, " "), "24 декабря 2026 г. · 1:01");
});

test("tracks and the length of a description", () => {
  assert.equal(trackLine(track(185.9, "Ann", "One")), "0:03:05 Ann — One");
  assert.equal(trackLine(track(3723, "", "Two")), "1:02:03 Two");
  assert.equal(trackLine(track(0, "", "")), "0:00:00");
  // 4000 bytes: letters of Russian take two.
  assert.equal(tooLong("ж".repeat(2000), []), false);
  assert.equal(tooLong("ж".repeat(2001), []), true);
  // (The blank line and "0:00:00 Two" are 13.)
  assert.equal(tooLong("ж".repeat(1993), [track(0, "", "Two")]), false);
  assert.equal(tooLong("ж".repeat(1994), [track(0, "", "Two")]), true);
});

test("numbers, languages, folders", () => {
  assert.deepEqual(["3", " 12 ", "0", "-1", "1.5", "", "три", "1e3"].map(episodeNumber), [3, 12, null, null, null, null, null, null]);
  assert.equal(languages("ru")[0][0], "ru");
  assert.deepEqual(languages("en-US")[0], ["en-US", "en-US"]);
  assert.equal(languages("").length, languages("ru").length);
  assert.equal(inFolder("/Users/dj/Music", "a.mp3"), "/Users/dj/Music/a.mp3");
  assert.equal(inFolder("C:\\Music\\", "a.mp3"), "C:\\Music\\a.mp3");
  assert.equal(inFolder("C:\\Music", "a.mp3"), "C:\\Music\\a.mp3");
});
