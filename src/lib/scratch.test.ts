import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  addNode,
  blank,
  cells,
  check,
  closedAt,
  curveAt,
  CURVES,
  cycleCurve,
  freeName,
  fromNodes,
  headAt,
  length,
  MAX_CUTS,
  MAX_SPEED,
  MAX_TRAVEL,
  moveNode,
  muteStroke,
  nodes,
  openSpans,
  padCaption,
  padFor,
  pointText,
  removeNode,
  sameShape,
  setClosed,
  setLength,
  type Shape,
  spanOf,
  stillListening,
  strokeAt,
  strokeMuted,
  svgPath,
  travelAt,
  TRY_RUN,
  underAt,
} from "./scratch.ts";
import type { Stroke, StrokeCurve } from "./types.ts";

const st = (beats: number, travel: number, curve: StrokeCurve = "smooth"): Stroke => ({ beats, travel, curve });
const shape = (strokes: Stroke[], closed: [number, number][] = []): Shape => ({ strokes, closed });
const near = (a: number, b: number, more = "") => assert.ok(Math.abs(a - b) < 1e-9, `${a} is not ${b} ${more}`);
const baby = () => blank();
const chirp = () => shape([st(0.5, 0.5, "early"), st(0.5, -0.5, "late")], [[0.36, 0.64]]);

/** What the engine asks of a pattern, said again: the editor must never make another. */
const takes = (p: Shape) =>
  p.strokes.length >= 1 &&
  p.strokes.length <= 64 &&
  p.strokes.every((s) => s.beats >= 1 / 64 - 1e-9 && Math.abs(s.travel) <= 4 + 1e-9 && Math.abs(s.travel / s.beats) <= 8 + 1e-9) &&
  p.strokes.reduce((n, s) => n + s.beats, 0) <= 16 + 1e-9 &&
  p.closed.length <= 32;

test("the curves are the engine's", () => {
  near(curveAt("smooth", 0.25), 0.15625);
  near(curveAt("early", 0.25), 0.4375);
  near(curveAt("late", 0.25), 0.0625);
  near(curveAt("even", 0.25), 0.25);
  for (const { id } of CURVES) {
    near(curveAt(id, 0), 0);
    near(curveAt(id, 1), 1);
  }
  const p = shape([st(1, 2, "early"), st(2, -1, "late"), st(1, 0)]);
  near(length(p), 4);
  near(travelAt(p, 0), 0);
  near(travelAt(p, 0.25), 0.875);
  near(travelAt(p, 1), 2);
  near(travelAt(p, 1.5), 2 - 0.0625);
  near(travelAt(p, 3.5), 1, "held still");
  near(travelAt(p, 9), 1, "past the end");
  near(travelAt(p, -1), 0);
  assert.deepEqual([0, 0.99, 1, 3.5, 9].map((b) => strokeAt(p, b)), [0, 0, 1, 2, 2]);
  assert.deepEqual(spanOf(p, 1), [1, 3]);
});

test("the fader is shut from the first beat of a span to just before its last", () => {
  const p = chirp();
  assert.deepEqual([0, 0.36, 0.5, 0.64, 0.9].map((b) => closedAt(p, b)), [false, true, true, false, false]);
  assert.deepEqual(openSpans(p), [
    [0, 0.36],
    [0.64, 1],
  ]);
  assert.deepEqual(openSpans(shape([st(1, 1)], [[0, 1]])), []);
  assert.deepEqual(openSpans(baby()), [[0, 1]]);
});

test("strokes to points and back", () => {
  const p = shape([st(0.5, 0.5, "early"), st(0.25, -0.75, "even"), st(1, 0, "late")]);
  const list = nodes(p);
  assert.deepEqual(list, [
    { beat: 0, travel: 0 },
    { beat: 0.5, travel: 0.5 },
    { beat: 0.75, travel: -0.25 },
    { beat: 1.75, travel: -0.25 },
  ]);
  assert.deepEqual(fromNodes(list, p.strokes.map((s) => s.curve)), p.strokes);
});

test("a moved point keeps the length, the order and the grid", () => {
  const p = shape([st(0.5, 0.5, "early"), st(0.5, -0.5, "late"), st(1, 1)]);
  const a = moveNode(p, 1, 0.33, 0.71);
  assert.deepEqual(nodes(a)[1], { beat: 0.3125, travel: 0.6875 }, "to a sixteenth");
  near(length(a), 2);
  assert.deepEqual(nodes(a).slice(2), nodes(p).slice(2), "the others stay");
  assert.deepEqual(a.strokes.map((s) => s.curve), ["early", "late", "smooth"]);
  assert.deepEqual(nodes(moveNode(p, 1, 0.33, 0.71, true))[1], { beat: 21 / 64, travel: 45 / 64 }, "finer with Shift");
  // Past a neighbour: up against it.
  assert.equal(nodes(moveNode(p, 1, 5, 0))[1].beat, 0.9375);
  assert.equal(nodes(moveNode(p, 1, -5, 0))[1].beat, 0.0625);
  // The last one: only up and down.
  const c = moveNode(p, 3, 1.2, 0.25);
  assert.deepEqual(nodes(c)[3], { beat: 2, travel: 0.25 });
  assert.equal(moveNode(p, 0, 0.2, 0.2), p, "the start stays");
  assert.equal(moveNode(p, 4, 0.2, 0.2), p);
  assert.equal(moveNode(p, 1, NaN, 0), p);
});

test("a point cannot be put where the engine would refuse it", () => {
  // A sixteenth from the start the record gets half a beat away at most.
  const p = moveNode(baby(), 1, 0.0625, 3);
  assert.deepEqual(nodes(p)[1], { beat: 0.0625, travel: 0.5 });
  assert.equal(nodes(moveNode(shape([st(8, 1), st(8, 0)]), 1, 8, 90))[1].travel, MAX_TRAVEL);
  // Up 4 and up 4 again: too near the start there is no place for it.
  const steep = shape([st(1, 4), st(1, 4)]);
  assert.ok(takes(moveNode(steep, 1, 0.05, 4)));
  // Whatever is done to a pattern, it stays one the engine takes.
  let r = 12345;
  const rnd = () => (r = (r * 16807) % 2147483647) / 2147483647;
  let q: Shape = baby();
  for (let n = 0; n < 4000; n++) {
    const i = 1 + Math.floor(rnd() * q.strokes.length);
    const [b, t, fine] = [rnd() * length(q) * 1.1, (rnd() - 0.5) * 12, rnd() < 0.3];
    const what = rnd();
    const was = q;
    if (what < 0.45) q = moveNode(q, i, b, t, fine);
    else if (what < 0.65) q = addNode(q, b, t, fine);
    else if (what < 0.75) q = removeNode(q, i);
    else if (what < 0.8) q = cycleCurve(q, i - 1);
    else if (what < 0.85) q = muteStroke(q, i - 1);
    else if (what < 0.95) q = setClosed(q, b, b + rnd(), rnd() < 0.6);
    else q = setLength(q, [0.5, 1, 2, 4, 8, 16][Math.floor(rnd() * 6)]);
    assert.ok(takes(q), `step ${n}: ${JSON.stringify(was)} → ${JSON.stringify(q)}`);
    assert.equal(check(q), null);
    if (what < 0.75) assert.ok(Math.abs(length(q) - length(was)) < 1e-6, `the length at step ${n}`);
  }
});

test("points put in and taken away", () => {
  const at = { index: 0 };
  const p = addNode(chirp(), 0.25, 0.25, false, at);
  assert.equal(at.index, 1);
  assert.deepEqual(nodes(p).map((n) => n.beat), [0, 0.25, 0.5, 1]);
  assert.deepEqual(p.strokes.map((s) => s.curve), ["early", "early", "late"], "both halves move as the whole did");
  assert.deepEqual(p.closed, chirp().closed);
  assert.deepEqual(nodes(removeNode(p, 1)), nodes(chirp()));
  assert.deepEqual(removeNode(p, 1).strokes, chirp().strokes);
  assert.equal(removeNode(p, 0), p, "the start stays");
  assert.equal(removeNode(p, 3), p, "and the end");
  const long = shape([st(1, 4), st(1, 4)]);
  assert.equal(removeNode(long, 1), long, "one way of 8 would be too long");
  // No room, no point.
  const tight = shape([st(1 / 64, 0), st(1, 0)]);
  assert.equal(addNode(tight, 0.01, 0, true), tight);
  const full = shape(Array.from({ length: 64 }, (_, i) => st(0.25, i % 2 ? -0.25 : 0.25)));
  assert.equal(addNode(full, 0.1, 0), full);
});

test("longer and shorter", () => {
  const p = shape([st(0.5, 0.5), st(0.5, -0.5)], [[0.2, 0.25], [0.8, 1]]);
  const two = setLength(p, 2);
  assert.deepEqual(two.strokes.slice(2), [{ beats: 1, travel: 0, curve: "even" }], "held still at the end");
  assert.deepEqual(setLength(two, 4).strokes.length, 3, "held still for longer");
  assert.deepEqual(setLength(two, 1).strokes, p.strokes, "and back");
  const half = setLength(shape([st(1, 1, "smooth")], [[0.25, 0.75]]), 0.5);
  assert.deepEqual(half.strokes, [{ beats: 0.5, travel: 0.5, curve: "smooth" }], "cut in the middle of a stroke");
  assert.deepEqual(half.closed, [[0.25, 0.5]]);
  assert.equal(setLength(p, 1), p);
  // The fast start of a stroke cut short still is a stroke the engine takes.
  assert.ok(takes(setLength(shape([st(0.5, 4, "early"), st(1, 0)]), 0.5)));
  assert.ok(takes(setLength(shape([st(0.505, 4, "even")]), 0.5)));
  assert.equal(length(setLength(p, 99)), 16);
});

test("curves in turn", () => {
  let p = baby();
  const seen = [p.strokes[0].curve];
  for (let i = 0; i < 4; i++) seen.push((p = cycleCurve(p, 0)).strokes[0].curve);
  assert.deepEqual(seen, ["smooth", "early", "late", "even", "smooth"]);
  assert.equal(p.strokes[1].curve, "smooth", "only that stroke");
  assert.equal(cycleCurve(p, 9), p);
});

test("the fader's spans are joined and split", () => {
  const p = shape([st(2, 0), st(2, 0)]);
  const a = setClosed(p, 1, 0.5, true);
  assert.deepEqual(a.closed, [[0.5, 1]], "drawn from right to left");
  assert.deepEqual(setClosed(a, 1, 1.5, true).closed, [[0.5, 1.5]], "one that touches");
  assert.deepEqual(setClosed(a, 2, 3, true).closed, [[0.5, 1], [2, 3]]);
  assert.deepEqual(setClosed(setClosed(a, 2, 3, true), 0.75, 2.5, true).closed, [[0.5, 3]], "one over both");
  assert.deepEqual(setClosed(a, 0.6, 0.7, false).closed, [[0.5, 0.6], [0.7, 1]], "a gap in the middle");
  assert.deepEqual(setClosed(a, 0, 4, false).closed, []);
  assert.deepEqual(setClosed(a, 0.9, 4, false).closed, [[0.5, 0.9]]);
  assert.deepEqual(setClosed(p, -3, 90, true).closed, [[0, 4]], "within the pattern");
  assert.deepEqual(p.closed, [], "the one before is as it was");
  // As many as there may be, and no more.
  let q: Shape = p;
  for (let i = 0; i < MAX_CUTS + 5; i++) q = setClosed(q, i / 16, i / 16 + 1 / 32, true);
  assert.equal(q.closed.length, MAX_CUTS);
  assert.equal(setClosed(q, 0.01, 0.02, false), q, "not by splitting either");
});

test("one stroke without sound", () => {
  const p = muteStroke(baby(), 1);
  assert.deepEqual(p.closed, [[0.5, 1]]);
  assert.deepEqual([0, 1].map((k) => strokeMuted(p, k)), [false, true]);
  assert.deepEqual(muteStroke(p, 1).closed, []);
  assert.deepEqual(muteStroke(chirp(), 0).closed, [[0, 0.64]], "with the span that ran on");
});

test("what the engine refuses, in words", () => {
  assert.equal(check(baby()), null);
  assert.equal(check(shape([])), "В скретче нет ни одного движения");
  assert.equal(check(shape([st(8, 0), st(8.1, 0)])), "Скретч длиннее 16 долей");
  assert.equal(check(shape([st(8, 0), st(8, 0)])), null);
  assert.equal(check(shape([st(0.25, 2.1)])), "Слишком быстрое движение: не больше 8 долей пластинки за долю");
  assert.equal(check(shape([st(0.25, MAX_SPEED * 0.25)])), null);
  const odd = "Движение в скретче — от 1/64 до 16 долей, не дальше 4 долей пластинки";
  for (const s of [st(8, 4.5), st(0.01, 0), st(1, NaN), st(Infinity, 0)]) assert.equal(check(shape([s])), odd);
  assert.equal(check(shape([st(1, 1)], [[0, NaN]])), odd);
  assert.equal(check(shape(Array.from({ length: 65 }, () => st(0.1, 0)))), "Слишком много точек");
  assert.equal(check(shape([st(4, 0)], Array.from({ length: 33 }, (_, i): [number, number] => [i / 10, i / 10 + 0.05]))), "Слишком много точек");
});

test("the line on the screen goes where the record does", () => {
  const p = shape([st(1, 1, "even"), st(1, -1, "smooth"), st(1, 1, "early"), st(1, -1, "late")]);
  assert.equal(svgPath(p, 100, 50), "M0 0L100 -50C133.33 -50 166.67 0 200 0Q250 -50 300 -50Q350 -50 400 0");
  // The Béziers are the curves themselves, not something like them.
  const y = { smooth: (t: number) => 3 * (1 - t) * t * t + t ** 3, early: (t: number) => 2 * (1 - t) * t + t * t, late: (t: number) => t * t };
  for (const c of ["smooth", "early", "late"] as const) for (const t of [0.1, 0.5, 0.8]) near(y[c](t), curveAt(c, t), c);
});

test("names not taken yet", () => {
  assert.equal(freeName("Мой", []), "Мой");
  assert.equal(freeName("Мой", ["мой", "Мой 2"]), "Мой 3");
  assert.equal(freeName("BABY 2", ["BABY", "BABY 2"]), "BABY 3");
  assert.equal(freeName("  ", []), "Мой");
  const long = "Очень длинное название скретча";
  assert.equal(freeName(long, []).length, 24);
  assert.ok(freeName(long, [freeName(long, [])]).length <= 24);
});

test("a pattern that came back from saving is no change to listen to", () => {
  const p = shape([st(0.3, 0.1), st(0.7, -0.1, "late")], [[0.2, 0.4]]);
  assert.ok(sameShape(p, structuredClone(p)));
  assert.ok(sameShape(p, shape([st(0.1 + 0.2, 0.1), st(0.7, -0.1, "late")], [[0.2, 0.4]])), "a hair off");
  assert.ok(!sameShape(p, setClosed(p, 0.5, 0.6, true)));
  assert.ok(!sameShape(p, cycleCurve(p, 1)));
  assert.ok(!sameShape(p, moveNode(p, 1, 0.3, 0.1625, true)));
  assert.ok(!sameShape(p, addNode(p, 0.5, 0)));
});

test("listening waits for the beat behind another scratch", () => {
  const begin = (first: number | null) => ({ deck: 0, since: 1000, first, heard: false });
  /** What becomes of it as the engine names these runs at these times. */
  const follow = (first: number | null, news: [number, number | null][]) => {
    const l = begin(first);
    return news.map(([at, run]) => stillListening(l, run, at));
  };
  // 90 BPM: pad 5 is named for 580 ms, then the pattern has its beat. It plays till a pad takes over.
  assert.deepEqual(follow(4, [[1016, 4], [1400, 4], [1580, 4], [1590, TRY_RUN], [9000, TRY_RUN], [9016, 4]]), [true, true, true, true, true, false]);
  // The same, with the pad pressed too shortly before to be known.
  assert.deepEqual(follow(null, [[990, null], [1016, 4], [1580, 4], [1590, TRY_RUN]]), [true, true, true, true]);
  // No word for a while (the window was busy): what comes then is the first one.
  assert.deepEqual(follow(null, [[990, null], [1700, 4], [1716, 4], [1733, TRY_RUN]]), [true, true, true, true]);
  // Nothing came of it: a pause, another track; or another pad after it.
  assert.deepEqual(follow(null, [[1016, null], [1499, null], [1516, null]]), [true, true, false]);
  assert.deepEqual(follow(4, [[1016, 4], [1580, 4], [1600, null]]), [true, true, false]);
  assert.deepEqual(follow(4, [[1016, 4], [1580, 2]]), [true, false]);
  // A pad right after it began.
  assert.deepEqual(follow(null, [[1016, TRY_RUN], [1200, 4], [1516, 4]]), [true, true, false]);
  // Stopped and at once begun again: the first word is still of the last time.
  assert.deepEqual(follow(TRY_RUN, [[1005, TRY_RUN], [1016, null], [1033, TRY_RUN], [1600, TRY_RUN]]), [true, true, true, true]);
});

test("a pattern's name on its pad", () => {
  assert.deepEqual(["BABY", "CHIRP", "FLARE", "CUT", "Мой 2"].map(padCaption), ["BABY", "CHIRP", "FLARE", "CUT", "Мой 2"].map((text) => ({ text, long: false })));
  assert.deepEqual(padCaption("TRANSFORMER"), { text: "TRANS\u200bFORMER", long: true });
  assert.deepEqual(padCaption("SCRIBBLE"), { text: "SCRIB\u200bBLE", long: true });
  assert.deepEqual(padCaption("Очень длинное название"), { text: "Очень длинное название", long: true });

  // Each half on a line of the narrowest pads: 37 px with two decks, 32 with
  // four in a window of 1100. Widths in ems, measured in the font of a Mac at this size and in Arial, the wider of the two.
  const em = { TRANS: 3.5, FORMER: 4.25, SCRIB: 3.1, BLE: 1.95, CHIRP: 3.2, FLARE: 3.3, BABY: 2.8, CRAB: 2.85, TEAR: 2.7 };
  const css = ["../styles.css", "../layouts.css"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const size = (selector: string) => {
    const at = css.lastIndexOf(selector + " {");
    assert.ok(at >= 0, selector);
    return Number(/font-size: ([\d.]+)px/.exec(css.slice(at, css.indexOf("}", at)))![1]);
  };
  const usual = size(".pad.named.scr-pat .pad-name");
  for (const [room, long] of [[37, size(".decks:not(.four) .pad.named.scr-long .pad-name")], [32, size(".decks.four .pad.named.scr-long .pad-name")]]) {
    for (const name of ["TRANSFORMER", "SCRIBBLE", "CHIRP", "FLARE", "BABY", "CRAB", "TEAR"]) {
      const c = padCaption(name);
      for (const half of c.text.split("\u200b")) assert.ok(em[half as keyof typeof em] * (c.long ? long : usual) <= room, `${half} in ${room} px`);
    }
  }
});

test("a file on a bank's pad", () => {
  assert.deepEqual(padFor("/m/ahh.fresh.wav", null, null), { path: "/m/ahh.fresh.wav", name: "ahh.fresh", color: null, at: { kind: "start" } });
  const old = { path: "/m/a.wav", name: "a", color: "#ff9f2e", at: { kind: "hot", index: 2 } } as const;
  assert.deepEqual(padFor("C:\\m\\b.wav", " Ahh ", old), { path: "C:\\m\\b.wav", name: "Ahh", color: "#ff9f2e", at: { kind: "start" } }, "the pad keeps its colour, the place was in the other file");
  assert.equal(padFor("/m/x.wav", "x".repeat(50), null).name.length, 32);
  assert.deepEqual([{ kind: "start" } as const, { kind: "cue" } as const, old.at, { kind: "time", secs: 62.5 } as const].map(pointText), ["Начало", "Кью-точка", "Хот-кью 3", "1:02.5"]);
});

test("the window draws the scratch, with the track as its ghost", () => {
  const d = { position: 30, rate: 1, duration: 200, playing: true, tempo: 0, slipPosition: null, scratch: null };
  near(headAt(d, 0.05), 30.05);
  assert.equal(underAt(d, 0.05), null);
  const s = { id: 2, beat: 0.4, position: 30.2, rate: -2, over: false };
  near(headAt({ ...d, scratch: s }, 0.05), 30.1);
  near(underAt({ ...d, scratch: s }, 0.05)!, 30.05);
  // Waiting for the beat, or over the track: the track is what is heard.
  for (const other of [{ ...s, beat: null }, { ...s, over: true }]) {
    near(headAt({ ...d, scratch: other }, 0.05), 30.05);
    assert.equal(underAt({ ...d, scratch: other }, 0.05), null);
  }
  // A paused deck: the record moves, the track waits.
  const paused = { ...d, rate: 0, playing: false, scratch: s };
  near(headAt(paused, 0.05), 30.1);
  assert.equal(underAt(paused, 0.05), 30);
  // As before without a scratch: a slip action, the ends of the track, an engine that says nothing of scratches.
  near(underAt({ ...d, slipPosition: 40 }, 0.05)!, 40.05);
  assert.equal(underAt({ ...d, slipPosition: 40, playing: false }, 0.05), 40);
  assert.equal(headAt({ ...d, position: 199.99 }, 0.1), 200);
  assert.equal(headAt({ ...d, position: 0.01, rate: -1 }, 0.1), 0);
  near(headAt({ ...d, scratch: undefined }, 0.05), 30.05);
});

test("a drag on the fader covers whole cells, whichever way it goes", () => {
  assert.deepEqual(cells(0.1, 0.24, false), [0.0625, 0.25]);
  assert.deepEqual(cells(0.24, 0.1, false), [0.0625, 0.25]);
  // A click is one cell, also on the line between two.
  assert.deepEqual(cells(0.3, 0.3, false), [0.25, 0.3125]);
  assert.deepEqual(cells(0.25, 0.25, false), [0.25, 0.3125]);
  assert.deepEqual(cells(0.1, 0.1, true), [6 / 64, 7 / 64]);
  // Shut and opened again over the same cells: as it was.
  const p = shape([st(1, 0.5), st(1, -0.5)], [[1.5, 2]]);
  const shut = setClosed(p, ...cells(0.1, 0.24, false), true);
  assert.deepEqual(shut.closed, [[0.0625, 0.25], [1.5, 2]]);
  assert.deepEqual(setClosed(shut, ...cells(0.1, 0.24, false), false).closed, p.closed);
});

// The modules that talk to the backend do not load here, so this reads them.
test("the editor keeps to its own run, resends only a change and saves once", () => {
  const editor = readFileSync(new URL("../components/ScratchEditor.tsx", import.meta.url), "utf8");
  for (const part of ["!stillListening(p, run?.id ?? null, live.receivedAt)", "sameShape(draft, told.current.pattern)", "if (saving) return;", "disabled={saving}", "if (opened.current !== at) return;"]) {
    assert.ok(editor.includes(part), part);
  }
});

test("the pads, the drop and the windows are wired", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const app = read("../App.tsx");
  for (const part of ["startScratch()", "stopScratch()", "<ScratchEditor />", "<ScratchBankEditor />"]) assert.ok(app.includes(part), part);
  assert.ok(read("../components/Mixer.tsx").includes("<ScratchView />"));
  // A pad lies on a deck: asked after the deck, it would never get the file.
  for (const [name, text] of [["App", app], ["Browser", read("../components/Browser.tsx")]]) {
    const drop = text.slice(text.indexOf("dropOnSamplerPad(el"));
    const [bank, load] = [drop.indexOf("dropOnBankPad(el"), drop.indexOf("loadTrack(")];
    assert.ok(bank > 0 && load > bank, name);
  }
  const pads = read("./pads.ts");
  for (const call of ["scratchPadDown(deck, i, shift)", "scratchPadUp(deck, i)", "bankPadDown(deck, i, shift)"]) assert.ok(pads.includes(call), call);
});
