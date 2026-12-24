import assert from "node:assert/strict";
import { test } from "node:test";
import { beatAt, timeOf, type Grid } from "./grid.ts";
import {
  alignText,
  barBeat,
  clampZoom,
  drawnDecks,
  eachBeat,
  phraseBar,
  phraseBeat,
  phraseOffset,
  phraseOrigin,
  readWaveView,
  samePhrase,
  sliderToZoom,
  tempoRatio,
  waveAxis,
  waveGrid,
  zoomToSlider,
} from "./rhythm.ts";

const near = (a: number, b: number, eps = 1e-6) => assert.ok(Math.abs(a - b) < eps, `${a} is not ${b}`);
const steady: Grid = { bpm: 120, firstBeat: 0.25 };
/** Played live: 120 at first, 100 between the last two anchors. */
const floating: Grid = { bpm: 120, firstBeat: 1, anchors: [[0, 1], [32, 17], [64, 17 + 32 * 0.6]] };

test("a full phrase starts where the second one does", () => {
  // The first is a short one: 4 bars.
  assert.equal(phraseOrigin(steady, [0.25, timeOf(steady, 16), timeOf(steady, 48)]), 16);
  assert.equal(phraseOrigin(steady, [timeOf(steady, 8)]), 8, "the only one");
  assert.equal(phraseOrigin(steady, null), 0, "not found: from the first bar");
  assert.equal(phraseOrigin(steady, []), 0);
  // Between the anchors the beats are longer.
  assert.equal(phraseOrigin(floating, [1, timeOf(floating, 40), timeOf(floating, 72)]), 40);
  // Seconds that went through a file: still that very beat.
  assert.equal(phraseOrigin(steady, [0.25, Number(timeOf(steady, 16).toFixed(4))]), 16);
});

test("where in the phrase", () => {
  assert.equal(phraseBeat(35, 16), 19);
  assert.equal(phraseBeat(48, 16), 0);
  // Before the first beat of the track too.
  assert.equal(phraseBeat(-3, 16), 13);
  assert.equal(phraseBeat(-16.5, 16), 31.5);
  const at = (x: number) => ({ at: x, bpm: 124 });
  assert.deepEqual([0, 3.9, 4, 18, 31.5].map((x) => phraseBar(at(x))), [1, 1, 2, 5, 8]);
  assert.deepEqual([0, 1.2, 4, 18, 31.5].map((x) => barBeat(at(x))), [0, 1, 0, 2, 3]);
  // A hair before a line, as the playhead is worked out between updates: on it.
  assert.deepEqual([phraseBar(at(31.99)), barBeat(at(31.99)), phraseBar(at(3.98))], [1, 0, 2]);
});

test("half and double tempo", () => {
  assert.equal(tempoRatio(87, 174), 2);
  assert.equal(tempoRatio(174, 87), 0.5);
  assert.equal(tempoRatio(126, 128), 1);
  assert.equal(tempoRatio(128, 100), 1);
  assert.equal(tempoRatio(128, 90), 0.5, "90 is nearer to 64 than to 128");
});

test("how far a phrase is off, the nearest way round", () => {
  assert.equal(phraseOffset(5, 5, 1), 0);
  assert.equal(phraseOffset(1, 31, 1), 2);
  assert.equal(phraseOffset(31, 1, 1), -2);
  assert.equal(phraseOffset(20, 4, 1), -16);
  // Twice as fast: two of our beats to one of the leader's.
  assert.equal(phraseOffset(10, 5, 2), 0);
  assert.equal(phraseOffset(12, 5, 2), 2);
  // Half as fast: both halves of our phrase go with one of the leader's.
  assert.equal(phraseOffset(4, 8, 0.5), 0);
  assert.equal(phraseOffset(20, 8, 0.5), 0);
  assert.equal(phraseOffset(19, 8, 0.5), -1);
  assert.ok(samePhrase({ at: 0.2, bpm: 124 }, { at: 31.9, bpm: 124 }));
  assert.ok(!samePhrase({ at: 16, bpm: 124 }, { at: 0, bpm: 124 }));
  assert.ok(samePhrase({ at: 16, bpm: 87 }, { at: 0, bpm: 174 }));
});

test("beats, bars and phrases in sight", () => {
  const kinds = (g: Grid, from: number, to: number, origin: number) => {
    const out: [number, number][] = [];
    eachBeat(g, timeOf(g, from), timeOf(g, to), origin, (t, kind) => out.push([Math.round(beatAt(g, t) * 1000) / 1000, kind]));
    return out;
  };
  assert.deepEqual(kinds(steady, 14.5, 20.5, 16), [[15, 0], [16, 2], [17, 0], [18, 0], [19, 0], [20, 1]]);
  assert.deepEqual(kinds(steady, -4, 0, 0), [[-4, 1], [-3, 0], [-2, 0], [-1, 0], [0, 2]]);
  // A floating grid past an anchor.
  assert.deepEqual(kinds(floating, 31, 33, 32), [[31, 0], [32, 2], [33, 0]]);
  // A wave a whole track wide does not take forever.
  let n = 0;
  eachBeat(steady, 0, 1e6, 0, () => n++);
  assert.ok(n <= 2001);
});

test("beats of decks with their tempos matched fall on the same place", () => {
  const w = 1400;
  // 126 slowed to 120; each at a beat of its own, a third of a beat in.
  const a: Grid = { bpm: 120, firstBeat: 0.31 };
  const b: Grid = { bpm: 126, firstBeat: 0.07 };
  const xs = (g: Grid, beat: number, tempo: number, zoom: number) => {
    const axis = waveAxis(timeOf(g, beat + 1 / 3), tempo, w, zoom);
    const out: number[] = [];
    eachBeat(g, axis.tAt(0), axis.tAt(w), 0, (t) => out.push(axis.xAt(t)));
    return out;
  };
  for (const zoom of [2, 8, 32]) {
    const [one, two] = [xs(a, 64, 0, zoom), xs(b, 200, 120 / 126 - 1, zoom)];
    assert.ok(one.length > 2 && one.length === two.length, `${one.length} and ${two.length} beats`);
    one.forEach((x, i) => near(x, two[i]));
    // Not matched, they part.
    assert.ok(Math.abs(one[0] - xs(b, 200, 0, zoom)[0]) > 0.5);
  }
  const axis = waveAxis(70, 0.05, w, 8);
  assert.equal(axis.xAt(70), 700, "the playhead in the middle");
  near(axis.xAt(axis.tAt(123)), 123);
  near(axis.tAt(w) - axis.tAt(0), 8 * 1.05);
});

test("the grid of a wave", () => {
  const snap = { bpm: 101, firstBeat: 0.7 };
  assert.deepEqual(waveGrid({ bpm: 120, firstBeat: 1, anchors: [] }, snap), { bpm: 101, firstBeat: 0.7 });
  const anchors: [number, number][] = [[0, 1], [32, 17]];
  assert.deepEqual(waveGrid({ bpm: 120, firstBeat: 1, anchors }, snap), { bpm: 120, firstBeat: 1, anchors });
  assert.equal(waveGrid({ bpm: null, firstBeat: 0, anchors: [] }, { bpm: null, firstBeat: 0 }), null);
});

test("which decks the common wave has", () => {
  const deck = (loaded: boolean, playing: boolean, outGain = 1) => ({ loaded, playing, outGain });
  const two = [0, 1];
  assert.deepEqual(drawnDecks([deck(true, true, 0.4), deck(true, true, 0.9)], two, null), { lead: 1, decks: [0, 1] });
  // One waits: it is not on the wave, however lately it was loaded.
  assert.deepEqual(drawnDecks([deck(true, true, 0), deck(true, false)], two, 1), { lead: 0, decks: [0] });
  // Nothing plays: the one loaded last stands still.
  assert.deepEqual(drawnDecks([deck(true, false), deck(true, false)], two, 1), { lead: 1, decks: [1] });
  // It was ejected: the other one.
  assert.deepEqual(drawnDecks([deck(true, false), deck(false, false)], two, 1), { lead: 0, decks: [0] });
  assert.deepEqual(drawnDecks([deck(false, false), deck(false, false)], two, 1), { lead: null, decks: [] });
  assert.deepEqual(drawnDecks([], two, null), { lead: null, decks: [] }, "no word from the engine yet");
  // Decks that are put away do not count.
  assert.deepEqual(drawnDecks([deck(true, true, 0.2), deck(false, false), deck(true, true)], two, null), { lead: 0, decks: [0] });
});

test("what a click on a phrase says", () => {
  assert.equal(alignText("B", 12, "A"), "Дека B: +12 долей — фраза как на деке A");
  assert.equal(alignText("A", -2, "B"), "Дека A: −2 доли — фраза как на деке B");
  assert.equal(alignText("C", 1, "B"), "Дека C: +1 доля — фраза как на деке B");
  assert.equal(alignText("B", -3.52, "A"), "Дека B: −3,5 доли — фраза как на деке A");
  assert.equal(alignText("B", 0, "A"), "Фразы уже совпадают");
  assert.equal(alignText("B", 0.04, "A"), "Фразы уже совпадают");
});

test("the zoom slider goes by doublings and stays in bounds", () => {
  for (const s of [2, 3.3, 8, 32]) near(sliderToZoom(zoomToSlider(s)), s);
  assert.deepEqual([zoomToSlider(2), zoomToSlider(8), zoomToSlider(32)], [1, 3, 5]);
  assert.deepEqual([clampZoom(0.5), clampZoom(99), sliderToZoom(9), zoomToSlider(1)], [2, 32, 32, 1]);
  // Whatever was kept: a number, or the usual.
  assert.deepEqual([clampZoom(Number("abc")), clampZoom(Number("")), clampZoom(-4), clampZoom(Number("12.5"))], [8, 8, 8, 12.5]);
});

test("the settings of the waves, whatever is kept", () => {
  const from = (kept: Record<string, string>) => readWaveView((k) => kept[k] ?? null);
  assert.deepEqual(from({}), { rhythm: false, mode: "decks", lyrics: true });
  assert.deepEqual(from({ "djmode.wave.rhythm": "1", "djmode.wave.mode": "stems", "djmode.wave.lyrics": "0" }), { rhythm: true, mode: "stems", lyrics: false });
  assert.deepEqual(from({ "djmode.wave.rhythm": "yes", "djmode.wave.mode": "constructor", "djmode.wave.lyrics": "" }), { rhythm: false, mode: "decks", lyrics: true });
  assert.deepEqual(
    readWaveView(() => {
      throw new Error("not allowed");
    }),
    { rhythm: false, mode: "decks", lyrics: true },
  );
});
