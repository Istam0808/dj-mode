// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import { clipTime, overlaid, type ClipOverlay, type ImageOverlay, type Overlay, type TextOverlay } from "./overlay.ts";
import { drawSides, OverlayLayer } from "./overlayLayer.ts";
import { keepTime } from "./player.ts";

// ------------------------------------------------- a page made up for it --

/** What was painted onto a canvas. */
type Painted = { what: string; at: number[]; alpha: number };

class El {
  tag: string;
  className = "";
  style: Record<string, string> = {};
  children: El[] = [];
  parent: El | null = null;
  textContent = "";
  src = "";
  private heard: Record<string, () => void> = {};
  constructor(tag: string) {
    this.tag = tag;
    made.push(this);
  }
  append(...els: El[]) {
    for (const e of els) this.appendChild(e);
  }
  appendChild(e: El) {
    e.parent = this;
    this.children.push(e);
  }
  remove() {
    if (this.parent) this.parent.children = this.parent.children.filter((c) => c !== this);
    this.parent = null;
  }
  removeAttribute(name: string) {
    if (name === "src") this.src = "";
  }
  addEventListener(name: string, fn: () => void) {
    this.heard[name] = fn;
  }
  tell(name: string) {
    this.heard[name]?.();
  }
  getBoundingClientRect() {
    return { of: this };
  }
}

class Img extends El {
  naturalWidth = 400;
  naturalHeight = 200;
  decoded = 0;
  decode() {
    this.decoded++;
    return this.src.includes("broken") ? Promise.reject(new Error("no picture")) : Promise.resolve();
  }
}

/** A film that takes a moment to jump, and goes by itself while it plays. */
class Film extends El {
  duration = 6;
  videoWidth = 1920;
  videoHeight = 1080;
  readyState = 4;
  paused = true;
  playbackRate = 1;
  ended = false;
  seeking = false;
  muted = false;
  error: { code: number } | null = null;
  jumps = 0;
  private now = 0;
  private wait = 0;
  get currentTime() {
    return this.now;
  }
  set currentTime(t: number) {
    this.now = Math.min(this.duration, t);
    this.jumps++;
    this.seeking = true;
    this.ended = false;
    this.wait = 0.05;
  }
  play() {
    if (this.ended) this.currentTime = 0;
    this.paused = false;
    return Promise.resolve();
  }
  pause() {
    this.paused = true;
  }
  load() {}
  tick(dt: number) {
    if (this.seeking) {
      this.wait -= dt;
      this.seeking = this.wait > 0;
    } else if (!this.paused) {
      this.now += dt * this.playbackRate;
      if (this.now >= this.duration) {
        this.now = this.duration;
        this.ended = this.paused = true;
      }
    }
  }
}

class Canvas extends El {
  width = 0;
  height = 0;
  painted: Painted[] = [];
  private x = context(this);
  getContext() {
    return this.x;
  }
}

function context(c: { painted: Painted[] }) {
  return {
    globalAlpha: 1,
    fillStyle: "",
    font: "",
    textBaseline: "",
    save() {},
    restore() {
      this.globalAlpha = 1;
    },
    clearRect() {
      c.painted = [];
    },
    measureText: (s: string) => ({ width: s.length * 10, fontBoundingBoxAscent: 80, fontBoundingBoxDescent: 20 }),
    fillText(s: string, x: number, y: number) {
      c.painted.push({ what: `${this.fillStyle} ${s}`, at: [x, y], alpha: this.globalAlpha });
    },
    drawImage(from: El, ...at: number[]) {
      c.painted.push({ what: from.tag, at, alpha: this.globalAlpha });
    },
  };
}

let made: El[] = [];
const page = globalThis as unknown as { document: unknown; getComputedStyle: unknown };
beforeEach(() => {
  made = [];
  page.document = { createElement: (tag: string) => new ({ img: Img, video: Film, canvas: Canvas }[tag] ?? El)(tag) };
  page.getComputedStyle = () => ({ fontFamily: "Inter" });
});
const settled = () => new Promise((r) => setTimeout(r, 0));

const at = { start: 10, end: 20, x: 0.5, y: 0.5, size: 0.5, fadeIn: 0, fadeOut: 0, anim: "none" } as const;
const text = (o: Partial<TextOverlay> = {}): TextOverlay => ({ ...at, size: 0.1, kind: "text", text: "Привет", color: "#ffffff", outline: "#000000", font: "sans", ...o });
const image = (o: Partial<ImageOverlay> = {}): ImageOverlay => ({ ...at, kind: "image", path: "/logo.png", ...o });
const clip = (o: Partial<ClipOverlay> = {}): ClipOverlay => ({ ...at, kind: "video", path: "/c.mp4", from: 0, fill: "loop", ...o });

function show(list: Overlay[], tireless = false) {
  const parent = new El("div");
  const bad: string[] = [];
  const layer = new OverlayLayer(parent as unknown as HTMLElement, { url: (p) => `asset:${p}`, onBad: (t) => bad.push(t), tireless });
  layer.fit(1600, 900);
  layer.set(list);
  const box = parent.children[0];
  return { layer, bad, parent, box, films: () => box.children.filter((e): e is Film => e instanceof Film) };
}

/** The layer with a deck at `place(secs)`, sixty times a second for `secs`. */
function run(s: ReturnType<typeof show>, secs: number, place: (t: number) => { at: number; playing?: boolean; rate?: number }, each: (at: number) => void = () => {}) {
  for (let k = 0; k < secs * 60; k++) {
    const p = place(k / 60);
    s.layer.draw(p.at, p.playing ?? true, p.rate ?? 1, 1);
    each(p.at);
    for (const f of s.films()) f.tick(1 / 60);
  }
}

// ----------------------------------------------------------------- tests --

test("a text is put on the page as text, whatever is written in it", () => {
  const words = "<img src=x onerror=alert(1)>\nб";
  const { layer, box } = show([text({ text: words, x: 0.25, y: 0.8 })]);
  assert.equal(box.style.display, "none");
  layer.draw(9, true, 1, 1);
  assert.equal(box.style.display, "none", "not yet");
  layer.draw(12, true, 1, 1);
  const [el] = box.children;
  assert.deepEqual([box.style.display, el.style.visibility], ["", "visible"]);
  assert.deepEqual([el.style.left, el.style.top, el.style.fontSize, el.style.color], ["25%", "80%", "90px", "#ffffff"]);
  assert.equal(el.style.transform, "translate(-50%, -50%)", "it stands by its middle");
  assert.deepEqual(el.children.map((c) => c.textContent), [words, ""]);
  assert.equal(made.filter((e) => e.tag === "img").length, 0);
  assert.equal(el.style.textShadow.split("#000000").length, 17, "drawn round about");
  // The screen became larger.
  layer.fit(3200, 1800);
  layer.draw(12, true, 1, 1);
  assert.equal(el.style.fontSize, "180px");
  layer.draw(20, true, 1, 1);
  assert.deepEqual([box.style.display, el.style.visibility], ["none", "hidden"]);
});

test("it moves in from its side, by the size of the screen", () => {
  const { layer, box } = show([text({ anim: "slide" }), text({ anim: "rise" }), text({ anim: "zoom", fadeIn: 1 })]);
  const see = () => box.children.map((e) => e.style.transform.replace("translate(-50%, -50%)", "").trim());
  layer.draw(10, true, 1, 1);
  assert.deepEqual(see(), ["translate(-400.0px, 0.0px) scale(1.0000)", "translate(0.0px, 72.0px) scale(1.0000)", "translate(0.0px, 0.0px) scale(0.6000)"]);
  layer.draw(10.5, true, 1, 1);
  assert.deepEqual(see(), ["", "", ""]);
  assert.equal(box.children[2].style.opacity, "0.5");
  // Half of this side is seen: all of it together.
  layer.draw(12, true, 1, 0.25);
  assert.deepEqual([box.style.opacity, box.children[2].style.opacity], ["0.25", "1"]);
});

test("a text being typed keeps its room", () => {
  const { layer, box } = show([text({ anim: "type" })]);
  layer.draw(10.18, true, 1, 1);
  const [seen, rest] = box.children[0].children;
  assert.deepEqual([seen.textContent, rest.textContent, rest.style.visibility], ["При", "вет", "hidden"]);
  layer.draw(12, true, 1, 1);
  assert.deepEqual([seen.textContent, rest.textContent], ["Привет", ""]);
  // Other words at the same length: written anew.
  layer.set([text({ anim: "type", text: "Привёт" })]);
  layer.draw(12, true, 1, 1);
  assert.equal(seen.textContent, "Привёт");
});

test("a picture is made ready ahead, and one that does not open is told of once", async () => {
  const { layer, bad, box } = show([image(), image({ path: "/a/broken.png" })]);
  const [good, broken] = box.children as Img[];
  assert.equal(good.src, "asset:/logo.png");
  layer.draw(4, true, 1, 1);
  assert.equal(good.decoded, 0);
  layer.draw(6, true, 1, 1);
  broken.naturalWidth = 0;
  broken.tell("error");
  await settled();
  layer.draw(12, true, 1, 1);
  assert.deepEqual([good.decoded, good.style.visibility, good.style.width], [1, "visible", "50%"]);
  assert.notEqual(broken.style.visibility, "visible");
  assert.ok(layer.rect(0));
  assert.equal(layer.rect(1), null);
  broken.tell("error");
  assert.deepEqual(bad, ["вставка: картинка не открылась — broken.png"]);
});

test("it says while something that is due is still being opened", async () => {
  const s = show([text(), image(), image({ path: "/a/broken.png" }), clip(), clip({ start: 100, end: 110 })]);
  s.layer.draw(1, true, 1, 1);
  assert.equal(s.layer.opening, false, "nothing is on the screen yet");
  s.layer.draw(12, true, 1, 1);
  assert.equal(s.layer.opening, true);
  const broken = s.box.children.find((e) => e.src.includes("broken")) as Img;
  broken.naturalWidth = 0;
  broken.tell("error");
  await settled();
  // The pictures are done with; the clip still has to jump to its place.
  s.layer.draw(12, true, 1, 1);
  assert.equal(s.layer.opening, true);
  run(s, 0.2, (t) => ({ at: 12 + t }));
  assert.equal(s.layer.opening, false);
  s.layer.rest();
  assert.equal(s.layer.opening, false);
});

test("a new list keeps the elements that still serve", async () => {
  const s = show([clip(), image(), text()]);
  s.layer.draw(12, true, 1, 1);
  const [film] = s.films();
  const [img, words] = s.box.children.filter((e) => e !== film);
  const count = made.length;
  // Dragged about, another text, the clip put on top.
  s.layer.set([image({ x: 0.1 }), text({ text: "Пока" }), clip({ x: 0.9, end: 30 })]);
  s.layer.draw(12, true, 1, 1);
  assert.equal(made.length, count, "nothing is made anew");
  assert.deepEqual([film.style.left, film.style.zIndex, img.style.left, img.style.zIndex], ["90%", "2", "10%", "0"]);
  assert.equal(words.children[0].textContent, "Пока");
  assert.equal(film.src, "asset:/c.mp4");
  // Another file: the old one is let go.
  s.layer.set([clip({ path: "/d.mp4" })]);
  assert.deepEqual([film.src, film.paused, film.parent], ["", true, null]);
  s.layer.draw(12, true, 1, 1);
  assert.deepEqual(s.films().map((f) => f.src), ["asset:/d.mp4"]);
  s.layer.destroy();
  assert.equal(s.parent.children.length, 0);
});

test("two of the same clip are not mixed up", () => {
  const s = show([clip({ from: 1 }), clip({ from: 3 })]);
  s.layer.draw(12, true, 1, 1);
  const [a, b] = s.films();
  s.layer.set([clip({ from: 1, x: 0.2 }), clip({ from: 3, x: 0.7 })]);
  assert.deepEqual([a.style.left, b.style.left], ["20%", "70%"]);
  // Another file for the first: the second plays on, and does not become it.
  s.layer.set([clip({ path: "/d.mp4" }), clip({ from: 3, x: 0.7 })]);
  assert.deepEqual([a.parent, b.parent], [null, s.box]);
});

test("at most three clips are open, however many there are", () => {
  const s = show(Array.from({ length: 6 }, (_, i) => clip({ path: `/${i}.mp4`, start: 10 + i, end: 30 })));
  let most = 0;
  run(s, 30, (t) => ({ at: 5 + t }), () => (most = Math.max(most, s.films().length)));
  assert.equal(most, 3);
  s.layer.draw(20, true, 1, 1);
  assert.deepEqual(s.films().map((f) => f.src).sort(), ["asset:/3.mp4", "asset:/4.mp4", "asset:/5.mp4"]);
  // What is left over by the other side; and nothing at all when it is off.
  assert.equal(s.layer.draw(20, true, 1, 1, 1), 1);
  assert.deepEqual(s.films().map((f) => f.src), ["asset:/5.mp4"]);
  const [last] = s.films();
  s.layer.rest();
  assert.deepEqual([s.films().length, last.src, s.box.style.display], [0, "", "none"]);
  assert.equal(s.layer.draw(200, true, 1, 1), 0);
});

test("in a mix the clips of both sides stay on the screen", () => {
  const a = show([clip({ path: "/a0.mp4" }), clip({ path: "/a1.mp4" })]);
  const b = show([clip({ path: "/b0.mp4" }), clip({ path: "/b1.mp4" }), clip({ path: "/b2.mp4" })]);
  let k = 0;
  const frame = (mix: number) => {
    const t = 11 + ++k / 60;
    drawSides(overlaid([0, 1], mix, () => true).map(({ deck, gain }) => ({ layer: [a, b][deck].layer, gain, t, playing: true, rate: 1 })));
    for (const f of [...a.films(), ...b.films()]) f.tick(1 / 60);
  };
  const seen = () => [a, b].map((s) => s.films().filter((f) => f.style.visibility === "visible").length);
  const opened = () => made.filter((e) => e.tag === "video").length;
  for (let i = 0; i < 30; i++) frame(0);
  assert.deepEqual(seen(), [2, 1], "beside what is seen, only as many as are left");
  for (let i = 1; i < 90; i++) {
    frame(i / 100);
    if (i > 20) assert.deepEqual(seen(), [2, 3], `at ${i / 100}`);
  }
  // About the middle nothing is closed and opened over and over.
  for (let i = 0; i < 60; i++) frame(i % 10 < 5 ? 0.49 : 0.51);
  assert.deepEqual([seen(), opened()], [[2, 3], 5]);
  frame(1);
  assert.deepEqual([a.films().length, b.films().length], [0, 3], "it is over: three in all again");
});

test("a file that is back is shown when the list comes anew, or is asked for", async () => {
  const s = show([image({ path: "/a/broken.png" }), clip(), image()]);
  s.layer.draw(12, true, 1, 1);
  (s.box.children[0] as Img).tell("error");
  const [film] = s.films();
  film.tell("error");
  const good = (s.box.children as Img[]).find((e) => e.src === "asset:/logo.png")!;
  // The same list, moved: they stay as they are.
  s.layer.set([image({ path: "/a/broken.png", x: 0.2 }), clip({ x: 0.2 }), image()]);
  s.layer.draw(12, true, 1, 1);
  assert.deepEqual([s.films().length, s.layer.rect(0)], [0, null]);
  s.layer.retry("/c.mp4");
  s.layer.draw(12, true, 1, 1);
  assert.deepEqual([s.films().length, s.layer.rect(0)], [1, null], "that one only");
  s.layer.retry();
  const again = (s.box.children as Img[]).find((e) => e.src === "asset:/a/broken.png")!;
  assert.deepEqual([again.style.left, again.style.zIndex, s.box.children.length], ["20%", "0", 3]);
  assert.ok(s.box.children.includes(good), "one that opened is left alone");
  // (Now it opens.)
  again.src = "asset:/a/back.png";
  s.layer.draw(12, true, 1, 1);
  await settled();
  s.layer.draw(12, true, 1, 1);
  assert.equal(again.style.visibility, "visible");
});

test("a file that did not open is tried again while it is due, and pushes nobody out", (t) => {
  let ms = 0;
  t.mock.method(performance, "now", () => ms);
  const s = show([image({ path: "/a/broken.png" }), clip({ path: "/0.mp4" }), clip({ path: "/1.mp4" }), clip({ path: "/2.mp4" }), clip({ path: "/3.mp4", end: 14 })], true);
  const tries = () => made.filter((e) => e.src.includes("broken")).length;
  const pic = () => s.box.children.find((e) => e.src.includes("broken")) as Img;
  pic().tell("error");
  ms = 60000;
  s.layer.draw(4, true, 1, 1);
  assert.equal(tries(), 1, "not due yet");
  s.layer.draw(6, true, 1, 1);
  assert.equal(tries(), 1);
  assert.equal(pic().style.zIndex, "0");
  assert.equal(made.filter((e) => e.tag === "img").length, 2, "made anew");
  pic().tell("error");
  ms += 9000;
  s.layer.draw(12, true, 1, 1);
  assert.equal(made.filter((e) => e.tag === "img").length, 2, "not in every frame");
  assert.equal(s.bad.length, 1, "and told of once");

  // The highest clip does not open; the other three are on the screen.
  s.films().find((f) => f.src.includes("3"))!.tell("error");
  s.layer.draw(12, true, 1, 1);
  const others = s.films();
  assert.equal(others.length, 3);
  ms += 20000;
  for (let i = 0; i < 3; i++) s.layer.draw(12, true, 1, 1);
  assert.deepEqual(s.films(), others, "nobody gives way to it");
  s.layer.set([image({ path: "/a/broken.png" }), clip({ path: "/0.mp4" }), clip({ path: "/1.mp4" }), clip({ path: "/3.mp4", end: 14 })]);
  for (let i = 0; i < 2; i++) s.layer.draw(12, true, 1, 1);
  assert.equal(s.films().filter((f) => f.src.includes("3")).length, 1, "there is room now");

  // The editor's own list waits until the file is found by hand.
  const calm = show([image({ path: "/b/broken.png" })]);
  (calm.box.children[0] as Img).tell("error");
  const count = made.length;
  ms += 60000;
  calm.layer.draw(12, true, 1, 1);
  assert.equal(made.length, count);
});

test("a clip the system does not play leaves its place to others", () => {
  const s = show([clip({ path: "/0.mp4" }), clip({ path: "/1.mp4" }), clip({ path: "/2.mp4" }), clip({ path: "/3.mp4" })]);
  s.layer.draw(12, true, 1, 1);
  const top = s.films().find((f) => f.src.includes("3"))!;
  top.error = { code: 4 };
  top.tell("error");
  s.layer.draw(12, true, 1, 1);
  assert.deepEqual(s.films().map((f) => f.src).sort(), ["asset:/0.mp4", "asset:/1.mp4", "asset:/2.mp4"]);
  assert.deepEqual(s.bad, ["вставка: клип не открылся (кодек не поддерживается системой) — 3.mp4"]);
});

test("a clip is silent, and not seen before it is in its place", () => {
  const s = show([clip({ from: 2 })]);
  s.layer.draw(12, true, 1, 1);
  const [f] = s.films();
  assert.equal(f.muted, true);
  assert.equal(f.jumps, 1, "it goes to its place first");
  assert.notEqual(f.style.visibility, "visible");
  run(s, 0.5, (t) => ({ at: 12 + t }));
  assert.equal(f.style.visibility, "visible");
});

/** How far a clip is from where the deck has it, over the last `secs`. */
function drift(o: ClipOverlay, secs: number, last: number, place: (t: number) => { at: number; playing?: boolean; rate?: number }) {
  const s = show([o]);
  let worst = 0;
  let k = 0;
  run(s, secs, place, (at) => {
    const [f] = s.films();
    if (++k > (secs - last) * 60 && f && !f.seeking) worst = Math.max(worst, Math.abs(f.currentTime - clipTime(o, at, f.duration).at));
  });
  return { worst, film: s.films()[0] };
}

test("a clip keeps to the deck: tempo, a jump, a loop, reverse, a pause", () => {
  const hold = clip({ end: 100, fill: "hold", from: 1 });
  const long = { ...hold, end: 14 };
  // Opened ahead, it starts on time.
  assert.ok(drift(hold, 8, 3, (t) => ({ at: 6 + t })).worst < 0.06);
  // Eight per cent faster.
  const fast = drift(long, 7, 2, (t) => ({ at: 6 + t * 1.08, rate: 1.08 }));
  assert.ok(fast.worst < 0.06, `${fast.worst}`);
  assert.ok(fast.film.playbackRate > 1.03, `${fast.film.playbackRate}`);
  // A jump forward and back again.
  assert.ok(drift(long, 4, 1, (t) => ({ at: t < 1 ? 10 + t : t < 2 ? 12 + (t - 1) : 10.5 + (t - 2) })).worst < 0.1);
  // The deck in a loop of a second and a half.
  assert.ok(drift(long, 9, 0.8, (t) => ({ at: 11 + (t % 1.5) })).worst < 0.1);
  // Backwards: it follows picture by picture.
  const back = drift(long, 2, 1, (t) => ({ at: 13.5 - t, rate: -1 }));
  assert.ok(back.worst < 0.12, `${back.worst}`);
  assert.equal(back.film.paused, true);
  // Stopped: it stands where the track does.
  const still = drift(long, 3, 1, (t) => ({ at: 10 + Math.min(t, 1.3), playing: t < 1.3, rate: t < 1.3 ? 1 : 0 }));
  assert.deepEqual([still.film.paused, still.worst < 0.05], [true, true]);
});

test("a clip goes round without beginning at its very start", () => {
  const o = clip({ from: 4, end: 40 });
  const s = show([o]);
  let first = Infinity;
  run(s, 15, (t) => ({ at: 10 + t }), () => {
    const [f] = s.films();
    if (f.style.visibility === "visible") first = Math.min(first, f.currentTime);
  });
  assert.ok(first >= 4, `seen at ${first}`);
  // Two seconds at a time: a jump for each round, and not many more.
  assert.ok(s.films()[0].jumps <= 9, `${s.films()[0].jumps} jumps`);
});

test("a clip played to its end does not begin anew before its time", () => {
  const f = new Film("video");
  const keep = (at: number) => keepTime(f as unknown as HTMLVideoElement, at, true, 1, f.duration);
  // A little ahead of the track, it is over first.
  f.currentTime = 5.99;
  f.tick(1);
  void f.play();
  f.tick(1);
  assert.deepEqual([f.ended, f.currentTime], [true, 6]);
  keep(5.93);
  assert.deepEqual([f.ended, f.currentTime, f.jumps], [true, 6, 1], "it waits at its last picture");
  keep(2.01);
  assert.deepEqual([f.currentTime, f.jumps], [2.01, 2]);
  // It is on its way: not sent anew in every frame.
  keep(4);
  assert.deepEqual([f.currentTime, f.jumps], [2.01, 2]);
});

test("backwards a clip is ready before it is come to", () => {
  const s = show([clip()]);
  s.layer.draw(23, true, 1, 1);
  assert.equal(s.films().length, 0);
  s.layer.draw(23, true, -1, 1);
  assert.equal(s.films().length, 1);
});

test("a slow and a fast clip fill their places", () => {
  const slow = drift(clip({ fill: "stretch" }), 6, 3, (t) => ({ at: 10 + t }));
  assert.ok(slow.worst < 0.06, `${slow.worst}`);
  assert.ok(Math.abs(slow.film.playbackRate - 0.6) < 0.05, `${slow.film.playbackRate}`);
});

test("the recording gets the same picture", async () => {
  const sheet = new Canvas("canvas");
  const x = sheet.getContext() as unknown as CanvasRenderingContext2D;
  const s = show([clip({ x: 0.25 }), image({ fadeIn: 4 }), text({ y: 0.9, start: 11, end: 13 })]);
  s.layer.draw(9, true, 1, 1);
  s.layer.paint(x, 800, 600);
  assert.deepEqual(sheet.painted, [], "nothing yet");
  await settled();
  run(s, 3, (t) => ({ at: 9 + t }));
  s.layer.draw(12, true, 1, 1);
  s.layer.paint(x, 800, 600);
  // A frame of 800 × 450 in the middle of 800 × 600: each half as wide as
  // it, by its own proportions, in the list's order.
  assert.deepEqual(sheet.painted[0], { what: "canvas", at: [0, 187.5, 400, 225], alpha: 1 });
  assert.deepEqual(sheet.painted[1], { what: "img", at: [200, 200, 400, 200], alpha: 0.5 });
  const words = sheet.painted[2];
  assert.equal(words.what, "canvas");
  assert.deepEqual([words.at[0] + words.at[2] / 2, words.at[1] + words.at[3] / 2], [400, 480], "its middle in its place");
  assert.equal(sheet.painted.length, 3);
  // The outline first, all round, the letters over it.
  const drawn = made.filter((e): e is Canvas => e instanceof Canvas).find((c) => c.painted.some((p) => p.what.endsWith("Привет")))!;
  assert.deepEqual(drawn.painted.map((p) => p.what), [...Array(16).fill("#000000 Привет"), "#ffffff Привет"]);

  // While a clip jumps there is nothing to take from it: its last picture stays.
  const kept = made.filter((e): e is Canvas => e instanceof Canvas).find((c) => c.painted.some((p) => p.what === "video"))!;
  s.films()[0].seeking = true;
  sheet.painted = [];
  s.layer.paint(x, 800, 600);
  assert.deepEqual([sheet.painted.length, kept.painted.length], [3, 1]);

  // Half way to the other side they fade as one.
  s.layer.draw(12, true, 1, 0.5);
  sheet.painted = [];
  s.layer.paint(x, 800, 600);
  assert.deepEqual(sheet.painted, [{ what: "canvas", at: [0, 0], alpha: 0.5 }]);
  s.layer.rest();
  sheet.painted = [];
  s.layer.paint(x, 800, 600);
  assert.deepEqual(sheet.painted, []);
});
