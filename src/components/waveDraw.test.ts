import assert from "node:assert/strict";
import { test } from "node:test";
import { pal } from "../lib/palette.ts";
import { drawTick } from "./waveDraw.ts";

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
