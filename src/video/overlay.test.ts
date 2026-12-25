// Run with `npm test` (Node's own test runner, no dependencies).
import assert from "node:assert/strict";
import { test } from "node:test";
import { CLIPS, clipsFor, clipsWanted, clipTime, crowdedAt, dragged, frameBox, lanes, letters, look, overlaid, type ClipOverlay, type Overlay, type TextOverlay } from "./overlay.ts";

const near = (a: number | undefined, b: number, what = "") => assert.ok(a != null && Math.abs(a - b) < 1e-6, `${what} ${a} is not ${b}`);
const at = { start: 10, end: 20, x: 0.5, y: 0.5, size: 0.1, fadeIn: 0, fadeOut: 0, anim: "none" } as const;
const text = (o: Partial<TextOverlay> = {}): TextOverlay => ({ ...at, kind: "text", text: "Привет", color: "#ffffff", outline: null, font: "sans", ...o });
const clip = (o: Partial<ClipOverlay> = {}): ClipOverlay => ({ ...at, kind: "video", path: "/c.mp4", from: 0, fill: "loop", ...o });

test("it is on the screen from its start until its end", () => {
  assert.equal(look(text(), 9.999), null);
  assert.deepEqual(look(text(), 10), { opacity: 1, dx: 0, dy: 0, scale: 1, chars: 6 });
  assert.ok(look(text(), 19.999));
  assert.equal(look(text(), 20), null, "the next one may begin here");
  assert.equal(look(text(), NaN), null);
  assert.equal(look(clip(), 15)?.chars, 0);
});

test("it comes and goes in its time", () => {
  const o = text({ fadeIn: 2, fadeOut: 4 });
  for (const [t, opacity] of [[10, 0], [11, 0.5], [12, 1], [16, 1], [18, 0.5], [19, 0.25]]) near(look(o, t)?.opacity, opacity, `at ${t}`);
  // Longer than there is room for: they meet in the middle, at full.
  const long = text({ fadeIn: 30, fadeOut: 8 });
  for (const [t, opacity] of [[12.5, 0.5], [15, 1], [17.5, 0.5]]) near(look(long, t)?.opacity, opacity, `at ${t}`);
});

test("how it comes in", () => {
  // Half a second, the most of the way at once: at the middle 1/8 is left.
  const see = (anim: Overlay["anim"], t: number) => look(text({ anim }), t)!;
  near(see("rise", 10).dy, 0.08);
  near(see("rise", 10.25).dy, 0.01);
  near(see("rise", 10.5).dy, 0);
  near(see("slide", 10).dx, -0.25);
  near(see("slide", 10.25).dx, -0.03125);
  near(see("slide", 11).dx, 0);
  near(see("zoom", 10).scale, 0.6);
  near(see("zoom", 10.25).scale, 0.95);
  near(see("zoom", 19.9).scale, 1, "it goes as it stands");
  // A short one: over half its time.
  near(look(text({ anim: "rise", end: 10.4 }), 10.1)?.dy, 0.01);
  near(look(text({ anim: "rise", end: 10.4 }), 10.2)?.dy, 0);
});

test("typed letter by letter", () => {
  const chars = (o: TextOverlay, t: number) => look(o, t)!.chars;
  const o = text({ anim: "type" });
  assert.deepEqual([10, 10.01, 10.18, 10.35, 10.36, 15].map((t) => chars(o, t)), [0, 1, 3, 6, 6, 6]);
  // A long text in a short time: all there by the middle.
  const long = text({ anim: "type", text: "а".repeat(500) });
  assert.deepEqual([chars(long, 12.5), chars(long, 15)], [250, 500]);
  assert.equal(chars(text({ anim: "type", text: "" }), 11), 0);
  // An emoji made of several signs is not typed in parts.
  assert.deepEqual(letters("a👩‍👩‍👧é\nб"), ["a", "👩‍👩‍👧", "é", "\n", "б"]);
});

test("a clip goes round, stands or is stretched", () => {
  const long = clip();
  assert.deepEqual(clipTime(long, 10, 4), { at: 0, rate: 1, running: true });
  assert.deepEqual(clipTime(long, 17, 4), { at: 3, rate: 1, running: true });
  assert.deepEqual(clipTime(long, 18, 4), { at: 0, rate: 1, running: true });
  // From its third second: that is where it goes round to.
  assert.deepEqual(clipTime(clip({ from: 3 }), 11.5, 4), { at: 3.5, rate: 1, running: true });

  const hold = clip({ fill: "hold", from: 1 });
  assert.deepEqual(clipTime(hold, 12, 4), { at: 3, rate: 1, running: true });
  assert.deepEqual(clipTime(hold, 13, 4), { at: 3.96, rate: 1, running: false });
  assert.deepEqual(clipTime(hold, 19, 4), { at: 3.96, rate: 1, running: false });

  const stretch = clip({ fill: "stretch", from: 1 });
  assert.deepEqual(clipTime(stretch, 15, 6), { at: 3.5, rate: 0.5, running: true });
  assert.deepEqual(clipTime(stretch, 12, 41), { at: 9, rate: 4, running: true });
  // Too slow or too fast to look at: at its own speed.
  assert.deepEqual(clipTime(stretch, 15, 3), { at: 2.96, rate: 1, running: false });
  assert.deepEqual(clipTime(stretch, 15, 45), { at: 6, rate: 1, running: true });
});

test("before and after its time a clip waits where it will be needed", () => {
  for (const fill of ["loop", "hold", "stretch"] as const) {
    assert.deepEqual(clipTime(clip({ fill, from: 1 }), 4, 6), { at: 1, rate: fill === "stretch" ? 0.5 : 1, running: false }, fill);
    assert.equal(clipTime(clip({ fill }), 21, 6).running, false, fill);
  }
  near(clipTime(clip(), 25, 6).at, 4);
  // A place past its end, a clip that has not told its length.
  assert.deepEqual(clipTime(clip({ from: 9 }), 12, 4), { at: 3.96, rate: 1, running: false });
  for (const length of [0, NaN, Infinity]) assert.deepEqual(clipTime(clip(), 12, length), { at: 0, rate: 1, running: false });
  assert.equal(clipTime(text(), 12, 4).running, false);
});

test("no more clips are open than the computer can take", () => {
  const shut = () => "shut" as const;
  const every = [clip(), text(), clip(), clip(), clip()];
  assert.equal(CLIPS, 3);
  assert.deepEqual(clipsWanted(every, 12, false, shut), [4, 3, 2], "the higher ones are seen");
  assert.deepEqual(clipsWanted(every, 12, false, shut, 1), [4]);
  assert.deepEqual(clipsWanted(every, 12, false, shut, 0), []);
  assert.deepEqual(clipsWanted(every, 12, false, (i) => (i === 3 ? "bad" : "shut")), [4, 2, 0]);
  // Those to come do not push out the one on the screen, however high.
  const coming = [clip(), clip({ start: 14, end: 30 }), clip({ start: 13, end: 30 }), clip({ start: 16, end: 30 })];
  assert.deepEqual(clipsWanted(coming, 12, false, shut), [0, 2, 1]);
});

test("a side that is seen has clips of its own, one that is not what is left", () => {
  assert.deepEqual([1, 0.5, 0.05].map((gain) => clipsFor(gain, 3)), [3, 3, 3]);
  assert.deepEqual([0, 1, 3, 5].map((open) => clipsFor(0, open)), [3, 2, 0, 0]);
});

test("a clip that has no room is known, and from when", () => {
  const four = [clip(), clip(), text(), clip(), clip()];
  assert.deepEqual(four.map((_, i) => crowdedAt(four, i)), [10, null, null, null, null]);
  // The third over it begins later; one of the others is over by then.
  const later = [clip(), clip({ start: 0 }), clip({ start: 5, end: 40 }), clip({ start: 14, end: 15 })];
  assert.equal(crowdedAt(later, 0), 14);
  assert.equal(crowdedAt([later[0], { ...later[1], end: 14 }, later[2], later[3]], 0), null);
  // One that does not open takes no place, nor is it this that hides it.
  const opens = (n: number) => (o: Overlay) => o !== four[n];
  assert.equal(crowdedAt(four, 0, opens(4)), null);
  assert.equal(crowdedAt(four, 0, opens(0)), null);
  // The same as is opened, at every moment.
  for (const list of [four, later]) {
    list.forEach((o, i) => {
      if (o.kind !== "video") return;
      let hidden: number | null = null;
      for (let t = o.start; t < o.end && hidden == null; t += 0.5) if (!clipsWanted(list, t, false, () => "shut").includes(i)) hidden = t;
      assert.equal(crowdedAt(list, i), hidden);
    });
  }
});

test("a clip is opened ahead and not closed at once", () => {
  const wants = (t: number, state: "open" | "shut", reverse = false) => clipsWanted([clip()], t, reverse, () => state).length > 0;
  assert.deepEqual([4.9, 5, 10, 19.9, 20].map((t) => wants(t, "shut")), [false, true, true, true, false]);
  assert.deepEqual([3.9, 4.1, 20, 24.9, 25].map((t) => wants(t, "open")), [false, true, true, true, false]);
  // Backwards it is come to from its end.
  assert.deepEqual([wants(24, "shut", true), wants(26, "shut", true)], [true, false]);
});

test("overlays go across with the picture, each deck's own", () => {
  const all = () => true;
  assert.deepEqual(overlaid([0, 1], 0, all), [{ deck: 0, gain: 1 }, { deck: 1, gain: 0 }]);
  // The side seen more has its clips opened first.
  assert.deepEqual(overlaid([2, 1], 0.75, all), [{ deck: 1, gain: 0.75 }, { deck: 2, gain: 0.25 }]);
  // The deck has another track already: not that one's, at no gain.
  assert.deepEqual(overlaid([0, 1], 0.25, (deck) => deck === 1), [{ deck: 1, gain: 0.25 }]);
});

test("the frame lies whole in the middle of any screen", () => {
  assert.deepEqual(frameBox(1920, 1080), { x: 0, y: 0, w: 1920, h: 1080 });
  assert.deepEqual(frameBox(1024, 768), { x: 0, y: 96, w: 1024, h: 576 });
  assert.deepEqual(frameBox(2520, 1080), { x: 300, y: 0, w: 1920, h: 1080 });
  assert.deepEqual(frameBox(0, 100), { x: 0, y: 0, w: 0, h: 0 });
});

test("bars that meet do not cover each other", () => {
  const bar = (start: number, end: number) => text({ start, end });
  assert.deepEqual(lanes([]), []);
  assert.deepEqual(lanes([bar(0, 10), bar(10, 20), bar(5, 15), bar(12, 14)]), [0, 0, 1, 2]);
  // By their time, not by their height.
  assert.deepEqual(lanes([bar(30, 40), bar(0, 35), bar(1, 2)]), [1, 0, 1]);
});

test("a bar is dragged within the track", () => {
  const beat = (t: number) => Math.round(t * 2) / 2;
  const drag = (part: "move" | "start" | "end", t: number, snap = beat) => {
    const o = dragged(text(), part, t, snap, 60);
    return [o.start, o.end];
  };
  assert.deepEqual(drag("move", 12.3), [12.5, 22.5]);
  assert.deepEqual(drag("move", -5), [0, 10]);
  assert.deepEqual(drag("move", 58), [50, 60]);
  assert.deepEqual(drag("start", 12.2), [12, 20]);
  assert.deepEqual(drag("start", -3), [0, 20]);
  assert.deepEqual(drag("end", 33.3, (t) => t), [10, 33.3]);
  assert.deepEqual(drag("end", 99), [10, 60]);
  // Never turned inside out.
  near(drag("start", 40)[0], 19.9);
  near(drag("end", 1)[1], 10.1);
  // Longer than the track (another file in its place): all of it.
  assert.deepEqual([dragged(text(), "move", 3, beat, 8)].map((o) => [o.start, o.end])[0], [0, 8]);
  assert.equal((dragged(text(), "move", 12, beat, 60) as TextOverlay).text, "Привет");
});
