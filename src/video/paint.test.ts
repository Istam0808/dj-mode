// Run with `npm test`. What is painted into a recording against what the page
// shows: the sizes and colours are read out of styles.css.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { type Caption, cut, ease, noCaption, paintCaption, seen, turn, wrap } from "./paint.ts";

/** Every letter is one wide. */
const letters = (s: string) => [...s].length;

test("words go onto lines, a longer one is broken", () => {
  assert.deepEqual(wrap(letters, "Через десять минут розыгрыш", 12), ["Через десять", "минут", "розыгрыш"]);
  assert.deepEqual(wrap(letters, "Достопримечательность тут", 8), ["Достопри", "мечатель", "ность", "тут"]);
  assert.deepEqual(wrap(letters, "раз   два", 20), ["раз два"]);
  assert.deepEqual(wrap(letters, "", 20), []);
  assert.deepEqual(wrap(letters, "  \n ", 20), []);
  // Its own line ends stay, an empty line too.
  assert.deepEqual(wrap(letters, "Перерыв\n\n10 минут", 20), ["Перерыв", "", "10 минут"]);
  // Never half of a letter, and never stuck where nothing fits.
  assert.deepEqual(wrap(letters, "🎤🎧🎵", 2), ["🎤🎧", "🎵"]);
  assert.deepEqual(wrap(letters, "аб", 0), ["а", "б"]);
});

test("a line that does not fit is cut", () => {
  assert.equal(cut(letters, "Маша", 4), "Маша");
  assert.equal(cut(letters, "Мария-Антуанетта", 6), "Мария…");
  assert.equal(cut(letters, "Маша", 0), "…");
});

test("the curve is that of the styles", () => {
  // cubic-bezier(0.25, 0.1, 0.25, 1), as a browser gives it.
  for (const [p, v] of [[-1, 0], [0, 0], [0.25, 0.4085], [0.5, 0.8024], [0.75, 0.9605], [1, 1], [7, 1]]) assert.ok(Math.abs(ease(p) - v) < 0.001, `${p}: ${ease(p)}`);
});

test("a part comes and goes, and turns back without a jump", () => {
  const c = noCaption();
  assert.equal(seen(c, "title", 5000), 0);
  turn(c, "title", true, 5000);
  assert.equal(seen(c, "title", 5000), 0);
  assert.ok(Math.abs(seen(c, "title", 5300) - 0.8024) < 0.001);
  // Told again and again, at every frame: it goes on.
  turn(c, "title", true, 5300);
  assert.equal(seen(c, "title", 5600), 1);
  turn(c, "title", false, 9000);
  assert.equal(seen(c, "title", 9000), 1);
  assert.equal(seen(c, "title", 9600), 0);
  // Switched half way: what is left takes as long as what was done.
  turn(c, "message", true, 0);
  turn(c, "message", false, 125);
  assert.ok(seen(c, "message", 125) > 0);
  assert.equal(seen(c, "message", 250), 0);
});

// -------------------------------------------------------- what is painted --

interface Text {
  text: string;
  x: number;
  y: number;
  color: string;
  align: string;
  size: number;
  weight: number;
  alpha: number;
  /** The clip it is seen through, from–to. */
  from: number;
  to: number;
}
interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
  color: string;
}

/** A canvas that only says what it was told. A letter is half as wide as
 * high, a line of the font 1.2 of its size. */
function canvas() {
  const texts: Text[] = [];
  const boxes: Box[] = [];
  let s = { font: "", fillStyle: "" as unknown, textAlign: "left", textBaseline: "", globalAlpha: 1, letterSpacing: "0px", clip: [-Infinity, Infinity], shadowColor: "", shadowBlur: 0, shadowOffsetY: 0 };
  let kept: (typeof s)[] = [];
  let rect = [0, 0];
  const size = () => Number(/([\d.]+)px/.exec(s.font)![1]);
  const x = {
    save: () => kept.push({ ...s }),
    restore: () => (s = kept.pop()!),
    beginPath() {},
    rect: (left: number, _y: number, w: number) => (rect = [left, left + w]),
    clip: () => (s.clip = [Math.max(s.clip[0], rect[0]), Math.min(s.clip[1], rect[1])]),
    translate() {},
    scale() {},
    createLinearGradient: () => ({ addColorStop() {} }),
    measureText: (t: string) => ({ width: letters(t) * (size() / 2 + parseFloat(s.letterSpacing)), fontBoundingBoxAscent: size() * 0.9, fontBoundingBoxDescent: size() * 0.3 }),
    fillText: (text: string, at: number, y: number) => texts.push({ text, x: at, y, color: String(s.fillStyle), align: s.textAlign, size: size(), weight: parseInt(s.font), alpha: s.globalAlpha, from: s.clip[0], to: s.clip[1] }),
    fillRect: (left: number, y: number, w: number, h: number) => boxes.push({ x: left, y, w, h, color: String(s.fillStyle) }),
  };
  for (const k of Object.keys(s) as (keyof typeof s)[]) if (k !== "clip") Object.defineProperty(x, k, { get: () => s[k], set: (v) => (s = { ...s, [k]: v }) });
  return { texts, boxes, x: x as unknown as CanvasRenderingContext2D, left: () => kept.length };
}

/** On a picture of 3200 × 2000 one em is 100. */
const [W, H, EM] = [3200, 2000, 100];
function paint(change: (c: Caption) => void, now = 10_000) {
  const c = noCaption();
  change(c);
  const p = canvas();
  paintCaption(p.x, c, W, H, now, "Inter");
  assert.equal(p.left(), 0, "every save has its restore");
  return p;
}

const css = readFileSync(new URL("../styles.css", import.meta.url), "utf8");
/** What the styles say of a class: only its own rule. */
function rule(cls: string): Record<string, string> {
  const body = new RegExp(`(?:^|\\n)\\${cls} \\{([^}]*)\\}`).exec(css)?.[1];
  assert.ok(body, `${cls} is not in styles.css`);
  return Object.fromEntries(body.split(";").filter((d) => d.includes(":")).map((d) => [d.slice(0, d.indexOf(":")).trim(), d.slice(d.indexOf(":") + 1).trim()]));
}
const looks = (t: Text | undefined, cls: string, extra: Record<string, string> = {}) => {
  const r = { ...rule(cls), ...extra };
  assert.ok(t, `${cls} is not painted`);
  assert.deepEqual([t.size / EM, t.weight, t.color], [parseFloat(r["font-size"]), Number(r["font-weight"] ?? 400), r.color], cls);
};

test("nothing to say, nothing painted", () => {
  const { texts, boxes } = paint(() => {});
  assert.deepEqual([texts, boxes], [[], []]);
});

test("a line of the lyrics is coloured as far as it is sung", () => {
  const { texts } = paint((c) => Object.assign(c.lyrics, { on: true, now: "Поезд уходит", next: "И остаётся", sung: 0.25 }));
  const [sung, rest, next] = texts;
  const edge = W * (0.04 + 0.92 * 0.25);
  assert.deepEqual([sung.text, sung.to, rest.text, rest.from], ["Поезд уходит", edge, "Поезд уходит", edge]);
  assert.deepEqual([sung.x, sung.align], [W / 2, "center"]);
  const now = rule(".vo-now");
  assert.ok(now.background.includes(`${sung.color} var(--sung), ${rest.color} var(--sung)`), "the colours of the page");
  looks(rest, ".vo-now", { color: rest.color });
  looks(next, ".vo-next");
  // The next line ends 7 % above the bottom, this one stands over it.
  assert.equal(rule(".vo-lyrics").bottom, "7%");
  assert.equal(next.y, H * 0.93 - next.size * 0.3);
  assert.ok(rest.y < next.y - next.size);
  // Nothing sung yet, and all of it.
  assert.equal(paint((c) => Object.assign(c.lyrics, { on: true, now: "а", next: "", sung: 0 })).texts.length, 1);
  assert.equal(paint((c) => Object.assign(c.lyrics, { on: true, now: "а", next: "", sung: 1 })).texts[0].color, sung.color);
});

test("the title in its frame, no wider than its words", () => {
  const { texts, boxes } = paint((c) => Object.assign(c.title, { on: true, singer: "Оля", artist: "Аврора", name: "Полуночный экспресс" }));
  assert.deepEqual(texts.map((t) => t.text), ["Поёт: Оля", "Аврора", "Полуночный экспресс"]);
  looks(texts[0], ".vo-singer");
  looks(texts[1], ".vo-artist");
  looks(texts[2], ".vo-name");
  const [box, bar] = boxes;
  assert.deepEqual([box.x, box.y, box.color, rule(".vo-title").background], [W * 0.04, H * 0.06, box.color, box.color]);
  assert.ok(Math.abs(box.w - (19 * 50 + 140 + 18)) < 0.01, `${box.w}`);
  assert.deepEqual([bar.w, rule(".vo-title")["border-left"]], [18, `0.18em solid ${bar.color}`]);
  // Without a singer his line takes no room.
  assert.ok(paint((c) => Object.assign(c.title, { on: true, artist: "Аврора", name: "Экспресс" })).boxes[0].h < box.h);
  // A long one goes onto more lines, and the frame is as wide as it may be.
  const long = paint((c) => Object.assign(c.title, { on: true, name: "Очень длинное название песни, ".repeat(4).trim() }));
  assert.ok(long.texts.length > 1);
  assert.ok(Math.abs(long.boxes[0].w - W * 0.7) < 0.01, `${long.boxes[0].w}`);
});

test("the singers, on the right", () => {
  const rows = [{ name: "1. Маша", song: "Песня — Ветер" }, { name: "2. Пётр", song: "Другая" }];
  const { texts, boxes } = paint((c) => Object.assign(c.singers, { on: true, rows, more: 3 }));
  assert.deepEqual(texts.map((t) => t.text), ["СЛЕДУЮЩИЕ ПЕВЦЫ", "1. Маша", "Песня — Ветер", "2. Пётр", "Другая", "и ещё 3"]);
  looks(texts[0], ".vo-singers-head");
  looks(texts[1], ".vo-singer-name", rule(".vo-singer-row.first .vo-singer-name"));
  looks(texts[2], ".vo-singer-song");
  looks(texts[3], ".vo-singer-name");
  looks(texts[5], ".vo-singers-more");
  assert.equal(boxes[0].color, rule(".vo-singers").background);
  assert.ok(Math.abs(boxes[0].x + boxes[0].w - W * 0.96) < 0.01);
  assert.ok(texts.every((t, i) => !i || t.y > texts[i - 1].y));
  // A name too long for it is cut on its line; the frame stops at 42 %.
  const long = paint((c) => Object.assign(c.singers, { on: true, rows: [{ name: `1. ${"Аннамария ".repeat(9)}`, song: "Песня" }], more: 0 }));
  assert.equal(long.texts.length, 3);
  assert.ok(long.texts[1].text.endsWith("…"));
  assert.ok(Math.abs(long.boxes[0].w - W * 0.42) < 0.01, `${long.boxes[0].w}`);
});

test("a message in the middle, over all the rest", () => {
  const { texts } = paint((c) => {
    Object.assign(c.message, { on: true, text: "Перерыв\n10 минут" });
    Object.assign(c.lyrics, { on: true, now: "Ла-ла", next: "", sung: 0 });
  });
  assert.deepEqual(texts.slice(-2).map((t) => [t.text, t.x, t.align]), [["Перерыв", W / 2, "center"], ["10 минут", W / 2, "center"]]);
  looks(texts.at(-1), ".vo-message");
  const [a, b] = texts.slice(-2);
  assert.equal(b.y - a.y, a.size * Number(rule(".vo-message")["line-height"]));
  // Its two lines stand round the middle.
  assert.ok(a.y < H / 2 && b.y > H / 2);
});

test("a part half way in is half seen", () => {
  const { texts, boxes } = paint((c) => {
    c.title.name = "Экспресс";
    turn(c, "title", true, 10_000 - 300);
  });
  const k = texts[0].alpha;
  assert.ok(Math.abs(k - 0.8024) < 0.001);
  assert.ok(Math.abs(boxes[0].x - (W * 0.04 - 60 * (1 - k))) < 0.01, "and on its way from the side");
});
