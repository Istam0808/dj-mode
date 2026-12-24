import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { BASES, cleanLook, contrast, DEFAULT_LOOK, derive, FONT_MAX, FONT_MIN, inUse, isLight, layoutFrom, luminance, MAIN, mixHex, readHex, RESONANCE, rowHeight, shows, TOKENS, type BaseTheme } from "./look.ts";
import { NIGHT, pal, paletteOf } from "./palette.ts";

const css = readFileSync(new URL("../themes.css", import.meta.url), "utf8");
const themeOf = (id: BaseTheme): Record<string, string> => {
  const at = css.indexOf(`[data-theme="${id}"]`);
  const block = css.slice(css.indexOf("{", at) + 1, css.indexOf("}", at));
  return Object.fromEntries([...block.matchAll(/--([\w-]+):\s*(#[0-9a-f]{6});/g)].map((m) => [m[1], m[2]]));
};

test("colours are read the way people paste them", () => {
  assert.equal(readHex("#1A2B3C"), "#1a2b3c");
  assert.equal(readHex(" 1a2b3c "), "#1a2b3c");
  assert.equal(readHex("#fff"), "#ffffff");
  for (const bad of ["", "#12", "#12345", "#1234567", "red", "rgb(0,0,0)", "#ggg"]) assert.equal(readHex(bad), null, bad);
});

test("mixing and contrast", () => {
  assert.equal(mixHex("#000000", "#ffffff", 0.5), "#808080");
  assert.equal(mixHex("#102030", "#ffffff", 0), "#102030");
  assert.equal(mixHex("#102030", "#aabbcc", 1), "#aabbcc");
  assert.equal(Math.round(contrast("#000000", "#ffffff")), 21);
  assert.equal(contrast("#777777", "#777777"), 1);
  assert.equal(contrast("#777777", "#ffffff"), contrast("#ffffff", "#777777"));
  // The usual example: #767676 is the lightest grey that passes on white.
  assert.ok(contrast("#767676", "#ffffff") >= 4.5 && contrast("#777777", "#ffffff") < 4.5);
});

test("a user theme that changes nothing is its base", () => {
  for (const b of BASES) {
    const base = themeOf(b.id);
    assert.equal(Object.keys(base).length, TOKENS.length, b.id);
    assert.deepEqual(derive(base, {}), base);
    assert.deepEqual(derive(base, Object.fromEntries(MAIN.map((m) => [m.token, base[m.token]]))), base, `${b.id}: its own colours, named`);
  }
});

test("the colours nobody picked follow the picked ones", () => {
  const night = themeOf("night");
  const paper = derive(night, { bg: "#dddddd", panel: "#f5f5f5", text: "#202020" });
  assert.ok(isLight(paper) && !isLight(night));
  assert.equal(paper.ink, "#202020", "lines drawn in ink are dark on light panels");
  assert.ok(luminance(paper["wave-bg"]) > 0.5);
  assert.notEqual(paper.line, night.line);
  // Quiet text can still be read, whatever the panel.
  for (const [panel, text] of [["#f5f5f5", "#202020"], ["#000000", "#ffffff"], ["#30343c", "#e0e0e0"], ["#444444", "#dddddd"]]) {
    const v = derive(night, { panel, text });
    assert.ok(contrast(v.muted, panel) >= 4.5, `${text} on ${panel}: ${v.muted}`);
  }
  // Text on filled buttons turns over with them.
  const deep = Object.fromEntries(["deck-a", "deck-b", "deck-c", "deck-d", "green"].map((t) => [t, "#202060"]));
  assert.equal(derive(night, deep)["on-accent"], "#ffffff");
  assert.equal(night["on-accent"], "#0a0c10");
  // One deck's colour leaves the rest of the window alone.
  const one = derive(night, { "deck-b": "#ff8800" });
  assert.deepEqual(TOKENS.filter((t) => one[t] !== night[t]), ["deck-b"]);
  // What a file gives itself stays.
  assert.equal(derive(night, { panel: "#223344", line: "#123456" }).line, "#123456");
  assert.equal(Object.keys(paper).length, TOKENS.length);
});

test("a theme file sets colours and nothing else", () => {
  // Names a file may have, as the app checks only their letters.
  const night = themeOf("night");
  const v = derive(night, { "font-ui": "#112233", radius: "#112233", "lib-font": "#112233", bg: "#102030" });
  assert.deepEqual(Object.keys(v).sort(), [...TOKENS].sort());
  assert.equal(v.bg, "#102030");
  // Kept by an earlier version, or written into the settings by hand.
  assert.deepEqual(cleanLook({ theme: "t1", base: "night", vars: { "font-ui": "#112233", bg: "#102030" } }).vars, { bg: "#102030" });
});

test("a look from the app, and anything else in its place", () => {
  assert.deepEqual(cleanLook(undefined), DEFAULT_LOOK);
  assert.deepEqual(cleanLook("junk"), DEFAULT_LOOK);
  assert.deepEqual(cleanLook({ theme: "day", base: "night", layout: "grid", libraryFont: 99, clock: "25", more: 1 }), { ...DEFAULT_LOOK, theme: "day", base: "day", libraryFont: 18 });
  assert.equal(cleanLook({ libraryFont: 2 }).libraryFont, 11);
  assert.equal(cleanLook({ libraryFont: NaN }).libraryFont, 13);
  const own = cleanLook({ theme: "t1", base: "amber", vars: { bg: "#111", panel: "red", text: 5 }, layout: "live", clock: "12" });
  assert.deepEqual(own, { theme: "t1", base: "amber", vars: { bg: "#111111" }, layout: "live", libraryFont: 13, clock: "12" });
  // Colours left over from a user theme do not tint a built-in one.
  assert.deepEqual(cleanLook({ theme: "night", vars: { bg: "#ff0000" } }).vars, {});
});

test("the simple layout puts away what is off, never what is on", () => {
  assert.equal(shows("simple", "fx", false), false);
  assert.equal(shows("simple", "fx", true), true);
  for (const l of ["normal", "live"] as const) assert.equal(shows(l, "sampler", false), true);
});

test("what counts as in use", () => {
  const off = { fxOn: [false, false, false], loop: null, roll: null };
  assert.equal(inUse.fx(off), false);
  assert.equal(inUse.fx({ fxOn: [false, false, true] }), true);
  assert.equal(inUse.fx(undefined), false, "no status yet");

  assert.equal(inUse.masterFx({ masterFxOn: [false, false, false] }, false), false);
  assert.equal(inUse.masterFx({ masterFxOn: [false, true, false] }, false), true);
  assert.equal(inUse.masterFx(null, true), true, "its panel is open");

  assert.equal(inUse.stems([1, 1, 1, 1, 1]), false);
  assert.equal(inUse.stems([0, 1, 1, 1, 1]), true);
  assert.equal(inUse.stems([1, 1, 1, 1, 0.9]), true, "one only turned down");

  const loop = { start: 1, end: 2, active: true };
  assert.equal(inUse.loops(off), false);
  assert.equal(inUse.loops({ loop, roll: null }), true);
  assert.equal(inUse.loops({ loop: { ...loop, active: false }, roll: null }), false);
  assert.equal(inUse.loops({ loop: null, roll: 0.5 }), true, "a roll is held");
  assert.equal(inUse.loops(undefined), false);

  const plain = { slip: false, keyLock: false, quantize: true };
  assert.equal(inUse.transportOpts(plain, true), false);
  for (const changed of [{ slip: true }, { keyLock: true }, { quantize: false }]) assert.equal(inUse.transportOpts({ ...plain, ...changed }, true), true, JSON.stringify(changed));
  assert.equal(inUse.transportOpts(plain, false), true, "the jog is not vinyl");

  assert.equal(inUse.keyShift(0), false);
  assert.equal(inUse.keyShift(-0.5), true);

  assert.equal(inUse.colorFx({ colorFx: "filter", resonance: RESONANCE }), false);
  assert.equal(inUse.colorFx({ colorFx: "echo", resonance: RESONANCE }), true);
  assert.equal(inUse.colorFx({ colorFx: "filter", resonance: 1 }), true, "the filter whistles, and the slider is in this menu");
  assert.equal(inUse.mixFx(null), false);
  assert.equal(inUse.mixFx("echo"), true);
  assert.equal(inUse.scratch(null, false), false);
  assert.equal(inUse.scratch({ decks: [{ scratch: null }, {}] }, false), false);
  assert.equal(inUse.scratch({ decks: [{ scratch: null }, { scratch: { beat: null } }] }, false), true, "waiting for the beat");
  assert.equal(inUse.scratch(null, true), true, "its waves are open");
  assert.equal(inUse.curve("full"), false);
  assert.equal(inUse.curve("cut"), true);

  const quiet = { playing: [false, false] };
  assert.equal(inUse.sampler(quiet, false, false), false);
  assert.equal(inUse.sampler({ playing: [false, true] }, false, false), true);
  assert.equal(inUse.sampler(quiet, true, false), true, "recording");
  assert.equal(inUse.sampler(undefined, false, true), true, "a sample is being edited");

  assert.equal(inUse.sandbox(null), false);
  assert.equal(inUse.sandbox({ sandbox: null }), false);
  assert.equal(inUse.sandbox({ sandbox: {} as never }), true);
  for (const on of [false, true]) {
    assert.equal(inUse.cast({ live: on }), on);
    assert.equal(inUse.announce({ announce: { playing: on, phones: false, progress: 0 } }), on);
    assert.equal(inUse.schedule({ since: on ? 1 : null }), on);
    assert.equal(inUse.midi(on ? [{}] : []), on);
    assert.equal(inUse.decks(on), on);
  }
  assert.equal(inUse.schedule(null), false);
  assert.equal(inUse.announce(null), false, "no status yet");
});

test("layouts by name and in turn", () => {
  assert.equal(layoutFrom("normal", "simple"), "simple");
  assert.equal(layoutFrom("simple", "next"), "normal");
  assert.equal(layoutFrom("normal", "next"), "live");
  assert.equal(layoutFrom("live", "next"), "simple");
  assert.equal(layoutFrom("live", "foo"), null);
});

test("`next` does not stick where «Просто» is refused", () => {
  // Deck C or D plays: the two-deck layout has to wait.
  const seen = ["normal"];
  for (let i = 0; i < 4; i++) seen.push(layoutFrom(seen[i] as "normal", "next", true)!);
  assert.deepEqual(seen, ["normal", "live", "normal", "live", "normal"]);
  assert.equal(layoutFrom("simple", "next", true), "normal");
  // Asked for by name: tried, so that the refusal is explained.
  assert.equal(layoutFrom("live", "simple", true), "simple");
});

test("library rows grow with the font, and are as ever at 13", () => {
  assert.equal(rowHeight(13), 28);
  const all = [11, 12, 13, 14, 15, 16, 17, 18].map(rowHeight);
  assert.deepEqual([FONT_MIN, FONT_MAX], [11, 18]);
  assert.deepEqual(all, [...all].sort((a, b) => a - b));
  for (const [i, h] of all.entries()) assert.ok(h >= (11 + i) * 1.4, "a line of text fits");
});

test("canvases start in the night theme and know a light ground", () => {
  const night = themeOf("night");
  for (const [t, v] of Object.entries(NIGHT)) assert.equal(v, night[t], t);
  assert.equal(pal.light, false);
  assert.equal(pal.inkA[8], "rgba(255,255,255,0.08)");
  assert.equal(pal.inkA.length, 101);
  const day = themeOf("day");
  const p = paletteOf((t) => day[t]);
  assert.equal(p.light, true);
  assert.deepEqual(p.deck, [day["deck-a"], day["deck-b"], day["deck-c"], day["deck-d"]]);
});
