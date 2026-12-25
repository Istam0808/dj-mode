// Run with `npm test`: node strips the types itself.
import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import type { SlideView } from "../lib/types.ts";
import { contain, fadeAt, shrink, Slides, unitName } from "./slides.ts";

test("how often, in words that follow the number", () => {
  assert.deepEqual([1, 2, 4, 5, 11, 21, 64].map((n) => unitName("bars", n)), ["такт", "такта", "такта", "тактов", "тактов", "такт", "такта"]);
  assert.deepEqual([2, 8, 12, 21, 600].map((n) => unitName("secs", n)), ["секунды", "секунд", "секунд", "секунду", "секунд"]);
});

test("a picture is whole and in the middle", () => {
  assert.deepEqual(contain(400, 300, 1600, 900), { x: 200, y: 0, w: 1200, h: 900 });
  assert.deepEqual(contain(3200, 900, 1600, 900), { x: 0, y: 225, w: 1600, h: 450 });
  // A small one is made larger: the screen is far from the guests.
  assert.deepEqual(contain(16, 9, 1600, 900), { x: 0, y: 0, w: 1600, h: 900 });
  assert.deepEqual(contain(0, 0, 1600, 900), { x: 0, y: 0, w: 0, h: 0 });
});

test("one comes over the other in its time", () => {
  assert.equal(fadeAt(1000, 1000, 2), 0);
  assert.equal(fadeAt(2000, 1000, 2), 0.5);
  assert.equal(fadeAt(9000, 1000, 2), 1);
  assert.equal(fadeAt(500, 1000, 2), 0);
  // At once.
  assert.equal(fadeAt(1000, 1000, 0), 1);
});

test("a photograph is kept no larger than the screen needs", () => {
  assert.equal(shrink(6000, 4000, 1920), 0.32);
  assert.equal(shrink(1000, 4000, 1000), 0.25);
  assert.equal(shrink(800, 600, 1920), 1);
});

// -------------------------------------------------- with a page made up --

interface Drawn {
  of: string;
  alpha: number;
}

/** What was drawn on a canvas since it was last filled with black. */
class FakeCanvas {
  width = 0;
  height = 0;
  /** The picture on it (of a canvas a picture was shrunk to). */
  of = "";
  drawn: Drawn[] = [];
  getContext() {
    const canvas = this;
    return {
      globalAlpha: 1,
      fillRect() {
        canvas.drawn = [];
      },
      drawImage(from: { of?: string; src?: string }) {
        canvas.of = from.src ?? "";
        canvas.drawn.push({ of: from.src ?? from.of ?? "", alpha: Math.round(this.globalAlpha * 100) / 100 });
      },
    };
  }
}

const opened: string[] = [];

class FakeImage {
  src = "";
  naturalWidth = 4000;
  naturalHeight = 2000;
  decode() {
    opened.push(this.src);
    return this.src.includes("broken") ? Promise.reject(new Error("no picture")) : Promise.resolve();
  }
}

const page = globalThis as unknown as { document: unknown; Image: unknown };

beforeEach(() => {
  page.document = { createElement: () => new FakeCanvas() };
  page.Image = FakeImage;
  opened.length = 0;
});

const view = (path: string | null, next: string | null = null): SlideView => ({ on: true, path, next, count: 2, problem: null });
const settled = () => new Promise((r) => setTimeout(r, 0));

function show() {
  const bad: string[] = [];
  const slides = new Slides({ most: 1920, url: (p) => p, onBad: (name) => bad.push(name) });
  return { slides, bad, seen: () => (slides.canvas as unknown as FakeCanvas).drawn, draw: (at: number, fade = 1) => slides.draw(at, fade, 1920, 1080) };
}

test("the next picture is open before it is shown, and comes over this one", async () => {
  const { slides, seen, draw } = show();
  assert.equal(slides.opening, false);
  slides.set(view("a", "b"));
  assert.deepEqual([slides.ready, slides.opening], [false, true]);
  assert.equal(draw(0), false);
  await settled();
  assert.deepEqual(opened, ["a", "b"]);
  assert.deepEqual([slides.ready, slides.opening], [true, false]);
  assert.equal(draw(0), true);
  assert.deepEqual(seen(), [{ of: "a", alpha: 1 }]);
  // It stands still: nothing to give to the graphics card.
  assert.equal(draw(500), false);

  slides.set(view("b", "a"));
  assert.equal(draw(1000), true);
  assert.equal(draw(1500), true);
  assert.deepEqual(seen(), [
    { of: "a", alpha: 0.5 },
    { of: "b", alpha: 0.5 },
  ]);
  assert.equal(draw(2000), true);
  assert.deepEqual(seen(), [{ of: "b", alpha: 1 }]);
  assert.equal(draw(2500), false);
  // Both were kept: neither is opened again.
  assert.deepEqual(opened, ["a", "b"]);
});

test("a fade is not cut short by the next picture", async () => {
  const { slides, seen, draw } = show();
  slides.set(view("a", "b"));
  await settled();
  draw(0);
  slides.set(view("b", "c"));
  draw(1000, 2);
  await settled();
  slides.set(view("c", "a"));
  draw(2000, 2);
  assert.deepEqual(seen(), [
    { of: "a", alpha: 0.5 },
    { of: "b", alpha: 0.5 },
  ]);
  draw(3000, 2);
  assert.deepEqual(seen(), [{ of: "b", alpha: 1 }]);
  draw(3010, 2);
  draw(4010, 2);
  assert.deepEqual(seen(), [
    { of: "b", alpha: 0.5 },
    { of: "c", alpha: 0.5 },
  ]);
});

test("a picture that does not open leaves the one before it, and is told of once", async () => {
  const { slides, bad, seen, draw } = show();
  slides.set(view("a", "/s/broken.png"));
  await settled();
  draw(0);
  slides.set(view("/s/broken.png", "a"));
  assert.equal(slides.ready, true);
  assert.equal(draw(1000), false);
  assert.deepEqual(seen(), [{ of: "a", alpha: 1 }]);
  // Round the folder once more.
  slides.set(view("a", "b"));
  slides.set(view("b", "/s/broken.png"));
  await settled();
  assert.deepEqual(bad, ["broken.png"]);
});

test("one that does not open is not waited for", async () => {
  const { slides } = show();
  slides.set(view("/s/broken.png"));
  assert.equal(slides.opening, true);
  await settled();
  assert.deepEqual([slides.ready, slides.opening], [false, false]);
});

test("with the slides off nothing is ready", async () => {
  const { slides, draw } = show();
  slides.set(view("a"));
  await settled();
  draw(0);
  slides.set(view(null));
  assert.equal(slides.ready, false);
  assert.equal(draw(1000), false);
});
