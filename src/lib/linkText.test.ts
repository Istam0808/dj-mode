import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileTitle, linkedText, linkKind, SELF_LINK, timesLabel, withoutSelf } from "./linkText.ts";
import type { LibraryTrack, TrackLinks } from "./types.ts";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("the toast names one track and counts several", () => {
  assert.equal(linkedText(1, "Лёд", ["Пламя"]), "Связано: «Лёд» → «Пламя»");
  assert.equal(linkedText(3, "Лёд", ["Пламя", "Дым", "Пепел"]), "Связано треков: 3");
  // Only the new ones are counted: two of the three were linked before.
  assert.equal(linkedText(1, "Лёд", ["Пламя", "Дым", "Пепел"]), "Связано треков: 1");
  assert.equal(linkedText(0, "Лёд", ["Пламя"]), "Уже связаны");
  assert.equal(linkedText(0, "Лёд", ["Пламя", "Дым"]), "Уже связаны");
});

test("a track is not linked to itself, nor twice", () => {
  assert.deepEqual(withoutSelf("/m/a.mp3", ["/m/b.mp3", "/m/a.mp3", "/m/c.mp3", "/m/b.mp3"]), ["/m/b.mp3", "/m/c.mp3"]);
  assert.deepEqual(withoutSelf("/m/a.mp3", ["/m/a.mp3"]), []);
  assert.match(SELF_LINK, /с самим собой/);
});

test("how a track is linked, the way after it first", () => {
  const t = (path: string) => ({ path }) as LibraryTrack;
  const links: TrackLinks = { direct: [t("/b"), t("/c")], backward: [t("/d"), t("/c")], near: [{ track: t("/e"), times: 2 }] };
  assert.equal(linkKind(links, "/b"), "direct");
  assert.equal(linkKind(links, "/c"), "direct");
  assert.equal(linkKind(links, "/d"), "backward");
  // Played near it is not linked.
  assert.equal(linkKind(links, "/e"), null);
  assert.equal(linkKind(null, "/b"), null);
});

test("times in words", () => {
  assert.deepEqual([1, 2, 4, 5, 11, 12, 21, 22].map(timesLabel), ["1 раз", "2 раза", "4 раза", "5 раз", "11 раз", "12 раз", "21 раз", "22 раза"]);
});

test("a file with no tags is called by its name", () => {
  assert.equal(fileTitle("/m/Set 1/01. Intro.flac"), "01. Intro");
  assert.equal(fileTitle("C:\\Music\\Дым.mp3"), "Дым");
  assert.equal(fileTitle("/m/.hidden"), ".hidden");
});

test("the place that links is asked before the deck it lies on", () => {
  // «Связать» is inside the deck: the other way round it would load.
  const browser = read("../components/Browser.tsx");
  const drop = browser.slice(browser.indexOf("const up = "), browser.indexOf('window.addEventListener("pointerup", up)'));
  const at = (s: string) => {
    const i = drop.indexOf(s);
    assert.ok(i >= 0, s);
    return i;
  };
  assert.ok(at("dropOnLink(") < at('closest("[data-deck]")'));
  // It is there only while the drag lasts.
  assert.ok(at("elementFromPoint(") < at("drag: null"));
});
