// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { lrcTime, nextRow, outOfOrder, plainText, readLyrics, rowAt, setTime, shiftWords, writeLyrics } from "./lyricsEdit.ts";

test("lyrics: plain text and LRC read into rows", () => {
  // Pasted words: a row per line, blank lines left out.
  const plain = readLyrics("﻿First line\n\n  Second  line \r\nThird");
  assert.deepEqual(plain, {
    head: [],
    rows: [
      { t: null, text: "First line" },
      { t: null, text: "Second  line" },
      { t: null, text: "Third" },
    ],
  });
  // LRC: tags kept, an offset worked into the times, repeats in time order.
  const lrc = readLyrics("[ar:Someone]\n[offset:+500]\n[00:10.00][00:30.50]Chorus\n[00:05.20]First <00:06.00>word\n[01:02]\n");
  assert.deepEqual(lrc.head, ["[ar:Someone]"]);
  assert.deepEqual(
    lrc.rows.map((r) => [r.t, r.text]),
    [
      [4.7, "First <00:05.50>word"],
      [9.5, "Chorus"],
      [30, "Chorus"],
      [62 - 0.5, ""],
    ],
  );
  // Some rows still without times: the order is the text's.
  assert.deepEqual(
    readLyrics("[00:20.00]B\nA\n[00:10.00]C").rows.map((r) => r.text),
    ["B", "A", "C"],
  );
});

test("lyrics: written back as LRC", () => {
  assert.equal(lrcTime(62.456), "01:02.46");
  assert.equal(lrcTime(0), "00:00.00");
  assert.equal(lrcTime(6000.5), "100:00.50");
  const doc = { head: ["[ti:Song]"], rows: [{ t: 1.5, text: "One" }, { t: null, text: "Two" }, { t: 70, text: "" }] };
  assert.equal(writeLyrics(doc), "[ti:Song]\n[00:01.50]One\nTwo\n[01:10.00]\n");
  // Read again, the same.
  assert.equal(writeLyrics(readLyrics(writeLyrics(doc))), writeLyrics(doc));
});

test("lyrics: timing the rows one by one", () => {
  let doc = readLyrics("One\nTwo <00:03.00>words\nThree");
  doc = setTime(doc, 0, 1.234);
  assert.equal(doc.rows[0].t, 1.23);
  assert.equal(nextRow(doc.rows, 0), 1);
  // A row with word times: they move with it.
  doc = { ...doc, rows: [doc.rows[0], { t: 2, text: "Two <00:03.00>words" }, doc.rows[2]] };
  doc = setTime(doc, 1, 2.5);
  assert.equal(doc.rows[1].text, "Two <00:03.50>words");
  assert.equal(plainText(doc.rows[1].text), "Two words");
  assert.equal(nextRow(doc.rows, 1), 2);
  // Everything timed: the next row along (the last stays the last).
  doc = setTime(doc, 2, 4);
  assert.equal(nextRow(doc.rows, 0), 1);
  assert.equal(nextRow(doc.rows, 2), 2);
  // Cleared.
  assert.equal(setTime(doc, 2, null).rows[2].t, null);
  // What is sung when, and rows out of order.
  assert.equal(rowAt(doc.rows, 0.5), -1);
  assert.equal(rowAt(doc.rows, 3), 1);
  assert.equal(rowAt(doc.rows, 10), 2);
  assert.deepEqual([...outOfOrder(setTime(doc, 2, 2).rows)], [2]);
  assert.equal(shiftWords("a <00:01.00>b", -2), "a <00:00.00>b");
});
