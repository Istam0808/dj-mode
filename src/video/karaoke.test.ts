// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { CDG_W, CdgPlayer } from "./cdg.ts";
import { lineAt, parseLrc, sungPart } from "./lrc.ts";

test("lrc: lines in time order, repeated tags, offset", () => {
  const lines = parseLrc("[ar:Someone]\n[offset:+500]\n[00:10.00][00:30.50]Chorus\n[00:05.20]  First   line \n\nno time here\n[01:02]Last");
  assert.deepEqual(
    lines.map((l) => [l.t, l.text]),
    [
      [4.7, "First line"],
      [9.5, "Chorus"],
      [30, "Chorus"],
      [61.5, "Last"],
    ],
  );
  assert.equal(lines[0].end, 9.5);
  assert.equal(lines[3].end, 66.5);
  assert.equal(lineAt(lines, 1), -1);
  assert.equal(lineAt(lines, 9.5), 1);
  assert.equal(lineAt(lines, 29.9), 1);
  assert.equal(lineAt(lines, 999), 3);
  assert.deepEqual(parseLrc("just words\nno times"), []);
});

test("lrc: word times light a line word by word", () => {
  const [l] = parseLrc("[00:01.00]<00:01.00>Hel<00:01.50>lo <00:02.00>world\n[00:04.00]next");
  assert.equal(l.text, "Hello world");
  assert.deepEqual(
    l.words?.map((w) => [w.t, w.text]),
    [
      [1, "Hel"],
      [1.5, "lo "],
      [2, "world"],
    ],
  );
  assert.equal(sungPart(l, 0.5), 0);
  assert.equal(sungPart(l, 1.5), 3 / 11);
  assert.equal(sungPart(l, 2), 6 / 11);
  assert.equal(sungPart(l, 5), 1);
  // Without word times: by the time to the next line.
  const [p] = parseLrc("[00:00.00]plain\n[00:02.00]next");
  assert.equal(p.words, null);
  assert.equal(sungPart(p, 1), 0.5);
});

/** One CD+G packet: command 9, instruction, 16 data bytes. */
function packet(instr: number, data: number[]): number[] {
  const p = new Array(24).fill(0);
  p[0] = 9;
  p[1] = instr;
  data.forEach((d, i) => (p[4 + i] = d));
  return p;
}

test("cdg: palette, clear, tiles, xor and scroll", () => {
  const red = [0x3c, 0x00];
  const white = [0x3f, 0x3f];
  // Palette 0–7: colour 1 red, colour 2 white.
  const palette = [0, 0, ...red, ...white, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
  const tile = (instr: number, c0: number, c1: number, row: number, col: number, bits: number) => packet(instr, [c0, c1, row, col, ...new Array(12).fill(bits)]);
  const bytes = new Uint8Array([
    ...packet(30, palette),
    ...packet(1, [1]), // all red
    ...tile(6, 1, 2, 1, 2, 0b111000), // left half of tile (row 1, col 2) white
    ...tile(38, 0, 3, 1, 2, 0b000111), // xor colour 3 into its right half
    ...packet(0, []), // nothing
    ...packet(20, [0, 0x10, 0]), // scroll right one tile, filling with colour 0
  ]);
  const p = new CdgPlayer(bytes);
  assert.equal(p.packets, 6);
  p.seek(2 / 300);
  assert.equal(p.pixel(0, 0), 1);
  assert.deepEqual(p.color(1), [255, 0, 0]);
  p.seek(4 / 300);
  assert.equal(p.pixel(12, 12), 2, "the tile's left half");
  assert.equal(p.pixel(17, 23), 1 ^ 3, "the right half, xored");
  assert.equal(p.pixel(11, 12), 1, "beside the tile");
  p.seek(1);
  assert.equal(p.pixel(18, 12), 2, "moved right by a tile");
  assert.equal(p.pixel(0, 100), 0, "the gap filled");
  // Back in time: drawn again from the start.
  p.seek(2 / 300);
  assert.equal(p.pixel(12, 12), 1);
  assert.equal(p.pixel(0, 100), 1);
  const img = { data: new Uint8ClampedArray(CDG_W * 216 * 4), width: CDG_W, height: 216 } as ImageData;
  p.draw(img);
  assert.deepEqual([...img.data.slice(0, 4)], [255, 0, 0, 255]);
});
