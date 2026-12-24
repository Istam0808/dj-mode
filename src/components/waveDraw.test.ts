import assert from "node:assert/strict";
import { test } from "node:test";
import { pal } from "../lib/palette.ts";
import { drawDeckShape, drawLyrics, drawStemShape, drawTick, songLines } from "./waveDraw.ts";

/** What is filled on a canvas: colour and box, in order. */
function fills(draw: (ctx: CanvasRenderingContext2D) => void) {
  const out: [string, number, number, number, number][] = [];
  const ctx = { fillStyle: "", fillRect: (x: number, y: number, w: number, h: number) => out.push([ctx.fillStyle, x, y, w, h]) };
  draw(ctx as unknown as CanvasRenderingContext2D);
  return out;
}

test("a hot cue on the overview has an edge of ink on a light ground", () => {
  const was = { ...pal };
  const draw = () => fills((ctx) => drawTick(ctx, 20.4, "#ffd23d"));
  assert.deepEqual(draw(), [["#ffd23d", 19, 0, 3, 6]], "on a dark one the colour alone, as ever");
  Object.assign(pal, { light: true, ink: "#0b1220" });
  // A pixel around it, first; the colour stays what the cue is known by.
  assert.deepEqual(draw(), [["#0b1220", 18, 0, 5, 7], ["#ffd23d", 19, 0, 3, 6]]);
  Object.assign(pal, was);
});

type Box = [x: number, y: number, w: number, h: number];

/** A canvas that writes down what is filled: the paths, and the texts. */
function canvas() {
  const paths: { color: string; alpha: number; boxes: Box[] }[] = [];
  const texts: { color: string; text: string; x: number }[] = [];
  const tabs: Box[] = [];
  let measured = 0;
  const ctx = {
    fillStyle: "",
    globalAlpha: 1,
    fill: (p: { boxes: Box[] }) => paths.push({ color: ctx.fillStyle, alpha: ctx.globalAlpha, boxes: p.boxes }),
    fillRect: (...b: Box) => tabs.push(b),
    fillText: (text: string, x: number) => texts.push({ color: ctx.fillStyle, text, x }),
    // Every letter is 6 px wide.
    measureText: (text: string) => (measured++, { width: text.length * 6 }),
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, paths, texts, tabs, measured: () => measured };
}
(globalThis as { Path2D?: unknown }).Path2D = class {
  boxes: Box[] = [];
  rect(...b: Box) {
    this.boxes.push(b);
  }
};

test("a deck on the common wave: its outline faint, its kicks strong", () => {
  const { ctx, paths } = canvas();
  // Low, mid, high, peak: a kick, then a loud hat.
  const data = new Uint8Array([255, 0, 0, 255, 0, 0, 200, 255, 0, 0, 0, 0]);
  drawDeckShape(ctx, data, 0, 6, 2, (x) => x / 2, 50, 40, "#35c8ff", 0.5);
  assert.deepEqual(paths, [
    { color: "#35c8ff", alpha: 0.175, boxes: [[0, 10, 2, 80], [2, 10, 2, 80]] },
    { color: "#35c8ff", alpha: 0.425, boxes: [[0, 10, 2, 80]] },
  ]);
  assert.equal(ctx.globalAlpha, 1);
  // Before the start and past the end of the track there is nothing.
  const off = canvas();
  drawDeckShape(off.ctx, data, 0, 6, 2, (x) => x / 2 - 10, 50, 40, "#35c8ff");
  drawDeckShape(off.ctx, data, 0, 6, 2, (x) => x / 2 + 3, 50, 40, "#35c8ff");
  assert.ok(off.paths.every((p) => !p.boxes.length));
  // Zoomed out, a column keeps the loudest of its bins.
  const far = canvas();
  drawDeckShape(far.ctx, data, 0, 2, 2, (x) => x * 1.5, 50, 40, "#35c8ff");
  assert.deepEqual(far.paths.map((p) => p.boxes), [[[0, 10, 2, 80]], [[0, 10, 2, 80]]]);
});

test("stems on the common wave go by their levels", () => {
  // Vocal, melody, bass, kick, hihat; one bin, all at full.
  const data = new Uint8Array(5).fill(255);
  const draw = (gains: number[], layer: "muted" | "heard") => {
    const { ctx, paths } = canvas();
    drawStemShape(ctx, data, gains, 0, 2, 2, () => 0, 50, 40, layer, "#abc", 1);
    return paths.map((p) => [p.alpha, p.boxes.map((b) => b[3])]);
  };
  // The kick solid, the rest light and as tall as the loudest of them, each
  // as loud as it is let through.
  assert.deepEqual(draw([0.25, 0.5, 0, 1, 0.25], "heard"), [[0.4, [40]], [1, [80]]]);
  assert.deepEqual(draw([0, 0, 0, 0.75, 0], "heard"), [[0.4, []], [1, [60]]]);
  // What is off keeps its height, or one would not see what is missing.
  assert.deepEqual(draw([0.25, 0.5, 0, 1, 0.25], "muted"), [[0.5, [80]]]);
  assert.deepEqual(draw([1, 1, 1, 0, 1], "muted"), [[0.5, [80]]], "a kick that is off is grey as any");
  assert.deepEqual(draw([1, 1, 1, 1, 1], "muted"), []);
  assert.deepEqual(draw([0, 0, 0, 0, 0], "heard"), []);
});

test("words stand where they are sung", () => {
  const lines = songLines("[00:01.00]First line\n[00:03.00]\n[00:05.00]Second\n[00:05.10]Too soon after\n[00:06.00]Third one\n[00:08.00]");
  assert.deepEqual(lines.map((l) => l.text), ["First line", "Second", "Too soon after", "Third one"]);
  const pps = 100;
  const at = (pos: number, fits = new Map(), left = 2) => {
    const c = canvas();
    drawLyrics(c.ctx, lines, (t) => 200 + (t - pos) * pps, pos, 1, 400, "#35c8ff", fits, left);
    return c;
  };
  // At 2 s the first line is sung; it began 100 px before the playhead.
  // The others are not in sight yet.
  assert.deepEqual(at(2).texts, [{ color: "#35c8ff", text: "First line", x: 104 }]);
  // In the gap at 3.5 s nothing is sung: the line is not lit. «Second» has
  // 10 px until the next one: left out rather than cut to nothing.
  const quiet = pal.inkA[85];
  assert.deepEqual(at(3.5).texts, [{ color: quiet, text: "First line", x: -46 }, { color: quiet, text: "Too soon af…", x: 364 }]);
  assert.deepEqual(at(5.5).texts.map((t) => [t.text, t.color]), [["Too soon af…", "#35c8ff"], ["Third one", quiet]]);
  // Lines are cut once, not every frame.
  const fits = new Map();
  assert.ok(at(5.5, fits).measured() > 0);
  assert.equal(at(5.52, fits).measured(), 0);
});

test("a line that is being sung stays in sight until the next one comes", () => {
  const lines = songLines("[00:10.00]A long one\n[00:20.00]Next");
  // The playhead `center` px from the left edge.
  const x = (pos: number, center = 200) => {
    const c = canvas();
    drawLyrics(c.ctx, lines, (t) => center + (t - pos) * 100, pos, 1, 400, "#35c8ff", new Map(), 32);
    return Math.round(c.tabs[0][0]);
  };
  assert.equal(x(11), 100, "where it began");
  assert.equal(x(14), 32, "held at the edge, beside the deck's letter");
  assert.equal(x(19.9), 32);
  assert.equal(x(19.9, 20), 30 - 4 - (10 * 6 + 8), "pushed off by the next one");
});
