// A deck does not get lower than what is on it, and the rows of the window
// never add up to more than the window: at every height from the smallest one
// (tauri.conf.json) up, in every layout. Worked out from the styles, with a
// small cascade; what only a browser knows (the height of a line of text) is
// in TEXT, as measured in WebKit.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const css = `${read("./styles.css")}\n${read("./layouts.css")}`.replace(/\/\*[\s\S]*?\*\//g, "");
const { minWidth, minHeight } = JSON.parse(read("../src-tauri/tauri.conf.json")).app.windows[0] as { minWidth: number; minHeight: number };

/** Title over artist, and the row of the times. */
const TEXT = { head: 36, times: 21 };

interface Rule {
  selector: string;
  /** Conditions of the media query round it: [feature, px]. */
  media: [string, number][];
  props: Record<string, string>;
}

const rules: Rule[] = [];
const collect = (text: string, media: [string, number][]) => {
  for (let at = 0; ; ) {
    const open = text.indexOf("{", at);
    if (open < 0) return;
    let end = open + 1;
    for (let depth = 1; depth > 0; end++) depth += text[end] === "{" ? 1 : text[end] === "}" ? -1 : 0;
    const [head, body] = [text.slice(at, open).trim(), text.slice(open + 1, end - 1)];
    at = end;
    if (head.startsWith("@media")) {
      const conditions = [...head.matchAll(/\(([\w-]+):\s*(\d+)px\)/g)].map((m): [string, number] => [m[1], Number(m[2])]);
      collect(body, conditions.length ? conditions : [["never", 0]]);
    } else if (!head.startsWith("@")) {
      const props = Object.fromEntries(body.split(";").flatMap((d) => (d.includes(":") ? [[d.slice(0, d.indexOf(":")).trim(), d.slice(d.indexOf(":") + 1).trim().replace(/\s+/g, " ")]] : [])));
      for (const selector of split(head, /,/)) rules.push({ selector, media, props });
    }
  }
};

/** Splits at the top level only: not inside :is(…). */
function split(s: string, by: RegExp): string[] {
  const out = [""];
  let depth = 0;
  for (const c of s.replace(/\s+/g, " ")) {
    depth += c === "(" ? 1 : c === ")" ? -1 : 0;
    if (!depth && by.test(c)) out.push("");
    else out[out.length - 1] += c;
  }
  return out.map((x) => x.trim()).filter(Boolean);
}
collect(css, []);

interface El {
  classes: string[];
  attrs?: Record<string, string>;
  parent: El | null;
  /** Classes of what it contains, for :has(). */
  inside?: string[];
}

type Weight = number;
const NO = -1;

/** The specificity with which a simple selector fits, or NO. */
function fits(el: El, compound: string): Weight {
  let weight = 0;
  for (let rest = compound; rest; ) {
    const m = /^(?:\.([\w-]+)|\[([\w-]+)(?:="([^"]*)")?\]|:(not|is|has)\(|(\*|[a-z]+))/.exec(rest);
    if (!m) return NO; // :hover and the like: not now
    let used = m[0].length;
    if (m[1]) {
      if (!el.classes.includes(m[1])) return NO;
      weight += 100;
    } else if (m[2]) {
      const v = el.attrs?.[m[2]];
      if (v == null || (m[3] != null && v !== m[3])) return NO;
      weight += 100;
    } else if (m[4]) {
      for (let depth = 1; depth > 0; used++) depth += rest[used] === "(" ? 1 : rest[used] === ")" ? -1 : 0;
      const args = split(rest.slice(m[0].length, used - 1), /,/);
      const got = args.map((a) => (m[4] === "has" ? (inside(el, a) ? 100 * a.split(".").length - 100 : NO) : fits(el, a)));
      if (m[4] === "not" ? got.some((w) => w >= 0) : got.every((w) => w < 0)) return NO;
      weight += m[4] === "not" ? Math.max(...args.map((a) => 100 * (a.match(/[.[]/g)?.length ?? 0))) : Math.max(...got);
    } else {
      return NO; // by tag: none of the parts asked about has such a rule
    }
    rest = rest.slice(used);
  }
  return weight;
}

const inside = (el: El, sel: string) => (el.inside ?? []).some((c) => sel.trim().replace(/^> ?/, "") === c);

function match(el: El, selector: string): Weight {
  const parts = split(selector.replace(/\s*>\s*/g, " > "), / /);
  const last = fits(el, parts.at(-1)!);
  if (last < 0 || parts.length === 1) return last;
  const direct = parts.at(-2) === ">";
  const rest = parts.slice(0, direct ? -2 : -1).join(" ");
  for (let up = el.parent; up; up = direct ? null : up.parent) {
    const w = match(up, rest);
    if (w >= 0) return w + last;
  }
  return NO;
}

interface Size {
  w: number;
  h: number;
}

/** Rules that set a property of an element, the strongest first: worked out
 * once, then only the size is looked at. */
const known = new Map<El, Map<string, Rule[]>>();
function rulesOf(el: El, prop: string): Rule[] {
  let of = known.get(el);
  if (!of) known.set(el, (of = new Map()));
  let list = of.get(prop);
  if (!list) {
    const found = rules.flatMap((rule, i) => (prop in rule.props ? [{ rule, i, weight: match(el, rule.selector) }] : [])).filter((r) => r.weight >= 0);
    of.set(prop, (list = found.sort((a, b) => b.weight - a.weight || b.i - a.i).map((r) => r.rule)));
  }
  return list;
}

function style(el: El, prop: string, { w, h }: Size): string | undefined {
  const holds = ([k, v]: [string, number]) => (k === "max-width" ? w <= v : k === "min-width" ? w >= v : k === "max-height" ? h <= v : k === "min-height" ? h >= v : false);
  return rulesOf(el, prop).find((r) => r.media.every(holds))?.props[prop];
}

/** A length in px: calc() and vh too. */
const px = (value: string, { h }: Size): number =>
  new Function("clamp", `return ${value.replace(/calc/g, "").replace(/([\d.]+)vh/g, (_, n) => `(${(n * h) / 100})`).replace(/px/g, "")}`)((lo: number, v: number, hi: number) => Math.max(lo, Math.min(v, hi)));

const num = (el: El, prop: string, size: Size, side = 0) => {
  const value = style(el, prop, size);
  assert.ok(value, `${el.classes.join(".")} has ${prop}`);
  const all = split(value, / /).map((v) => px(v, size));
  // padding and gap: one value for all sides, or one a side.
  return all[Math.min(side, all.length - 1)] ?? all[0];
};

/** Rows of a grid in the space there is: from their least up, all by the
 * same, each to its most; what is left goes to the 1fr ones. */
function rows(template: string, space: number, size: Size): number[] {
  const tracks = split(template, / /).map((t) => {
    const m = /^minmax\((.*)\)$/.exec(t);
    const [lo, hi] = m ? split(m[1], /,/) : [t, t];
    return { min: px(lo, size), max: hi.endsWith("fr") ? null : px(hi, size) };
  });
  const out = tracks.map((t) => t.min);
  let left = space - out.reduce((a, b) => a + b, 0);
  for (;;) {
    const open = tracks.flatMap((t, i) => (t.max != null && out[i] < t.max - 1e-6 ? [i] : []));
    if (left <= 1e-6 || !open.length) break;
    const step = Math.min(left / open.length, ...open.map((i) => tracks[i].max! - out[i]));
    for (const i of open) out[i] += step;
    left -= step * open.length;
  }
  const flexible = tracks.flatMap((t, i) => (t.max == null ? [i] : []));
  assert.equal(flexible.length, 1, template);
  out[flexible[0]] += Math.max(0, left);
  return out;
}

type Look = { layout: "simple" | "normal" | "live"; four: boolean; /** The common wave is on. */ rhythm?: boolean };

const made = new Map<string, ReturnType<typeof make>>();
function parts(look: Look, gridEditor: boolean) {
  const key = `${look.layout} ${look.four} ${!!look.rhythm} ${gridEditor}`;
  const p = made.get(key) ?? make(look, gridEditor);
  made.set(key, p);
  return p;
}

function make({ layout, four, rhythm }: Look, gridEditor: boolean) {
  const el = (parent: El | null, classes: string, more: Partial<El> = {}): El => ({ parent, classes: classes.split(" "), ...more });
  const waves = rhythm ? [".wave-strip.with-rhythm", ...(four ? [".wave-strip.four.with-rhythm"] : [])] : [];
  const app = el(null, "app", { attrs: { "data-layout": layout }, inside: [...(four ? [".decks.four"] : []), ".decks", ".sampler", ...waves] });
  const strip = el(app, `wave-strip${four ? " four" : ""}${rhythm ? " with-rhythm" : ""}`);
  const decks = el(app, four ? "decks four" : "decks");
  const deck = el(decks, "deck deck-left", { attrs: { "data-deck": "0" }, inside: gridEditor ? [".grid-editor"] : [] });
  const controls = el(el(deck, "deck-body"), "deck-controls");
  const block = el(controls, "pad-block");
  const loops = el(controls, "loops");
  const editor = el(controls, "grid-editor");
  return {
    app,
    strip,
    common: el(strip, "rw-row"),
    wave: el(strip, "wave-row"),
    decks,
    deck,
    controls,
    block,
    loops,
    editor,
    title: el(el(el(deck, "deck-head"), "deck-title"), "title"),
    artist: el(el(el(deck, "deck-head"), "deck-title"), "artist"),
    overview: el(deck, "overview"),
    times: el(deck, "deck-times"),
    padHead: el(block, "pad-head"),
    pads: el(block, "pads"),
    pad: el(el(block, "pads"), "pad set"),
    loopRow: el(loops, "loop-row"),
    loop: el(el(loops, "loop-row"), "small"),
    editorHead: el(editor, "grid-head"),
    editorRow: el(el(editor, "grid-row"), "small"),
    rack: el(deck, "fx-rack"),
    fx: el(el(deck, "fx-rack"), "fx-slot"),
    stems: el(deck, "stems-row"),
    stem: el(el(deck, "stems-row"), "stem"),
    big: el(el(deck, "transport"), "big play"),
    // The panel MASTER FX: in the mixer, which is among the decks.
    masterRack: el(el(el(decks, four ? "mixer four" : "mixer"), "master-fx-panel"), "fx-rack"),
  };
}

/** What a deck holds with its effects, stems and loops out, in px. */
function deckNeeds(look: Look, gridEditor: boolean, size: Size): number {
  const p = parts(look, gridEditor);
  const n = (el: El, prop: string, side = 0) => num(el, prop, size, side);
  const edges = 2 + n(p.deck, "padding") + n(p.deck, "padding", 2);
  const gap = n(p.deck, "gap");
  const shown = (el: El, height: number) => (style(el, "display", size) === "none" ? 0 : height);
  const fx = shown(p.rack, n(p.fx, "height"));
  const stems = shown(p.stems, n(p.stem, "height"));
  if (!look.four) {
    const pads = n(p.padHead, "height") + 2 * n(p.block, "gap") - n(p.block, "gap") + 2 * n(p.pad, "height") + n(p.pads, "gap");
    // «Просто» has no jumps.
    const loopRows = look.layout === "simple" ? 2 : 3;
    const body = gridEditor ? n(p.editorHead, "height") + 5 * (n(p.editorRow, "height") + n(p.editor, "gap")) : pads + n(p.controls, "gap") + loopRows * n(p.loop, "height") + (loopRows - 1) * n(p.loops, "gap");
    return edges + TEXT.head + n(p.overview, "height") + TEXT.times + body + fx + stems + n(p.big, "height") + 6 * gap;
  }
  const areas = [...style(p.deck, "grid-template-areas", size)!.matchAll(/"([^"]+)"/g)].map((m) => m[1].split(" "));
  const beside = areas.some((r) => r.includes("over") && r.includes("times"));
  const lines = [p.title, p.artist].map((el) => style(el, "line-height", size));
  const head = lines.every(Boolean) ? px(lines[0]!, size) + px(lines[1]!, size) : TEXT.head;
  const over = n(p.overview, "height");
  const times = beside ? Math.max(over, n(p.times, "height")) : over + TEXT.times;
  const pads = n(p.padHead, "height") + n(p.block, "gap") + 2 * n(p.pad, "min-height") + n(p.pads, "gap");
  const loops = 3 * n(p.loopRow, "min-height") + 2 * n(p.loops, "gap");
  const editorRow = px(/minmax\(([^,]+),/.exec(style(p.editor, "grid-template-rows", size)!)![1], size);
  const body = gridEditor ? 3 * editorRow + 2 * n(p.editor, "gap") : Math.max(pads, loops);
  return edges + head + times + body + fx + stems + n(p.big, "height") + (areas.length - 1) * gap;
}

const PLAIN: Look[] = [
  { layout: "simple", four: false },
  { layout: "normal", four: false },
  { layout: "live", four: false },
  { layout: "normal", four: true },
  { layout: "live", four: true },
];
const LOOKS: Look[] = PLAIN.flatMap((l) => [l, { ...l, rhythm: true }]);
const nameOf = (l: Look, s: Size) => `${l.layout}, ${l.four ? 4 : 2} decks${l.rhythm ? ", common wave" : ""}, ${s.w}x${s.h}`;

function windowRows(look: Look, size: Size): number[] {
  const { app } = parts(look, false);
  const space = size.h - num(app, "padding", size) - num(app, "padding", size, 2) - 3 * num(app, "gap", size);
  const template = style(app, "grid-template-rows", size)!.replace(/var\((--[\w-]+), ([^)]+)\)/g, (_, name, otherwise) => style(app, name, size) ?? otherwise);
  const out = rows(template, space, size);
  assert.ok(out.reduce((a, b) => a + b, 0) <= space + 0.5, `${nameOf(look, size)}: ${out.map(Math.round)} is more than ${space}`);
  return out;
}

const sizes = [minWidth, 1280, 1440, 1920].flatMap((w) => Array.from({ length: 1100 - minHeight }, (_, i) => ({ w, h: minHeight + i })));

test("the rows fit into the window at every height", () => {
  for (const look of LOOKS) {
    for (const size of sizes) {
      const [, waves, , bottom] = windowRows(look, size);
      assert.ok(bottom >= 128 - 0.5, `${nameOf(look, size)}: ${bottom} for the library and the sampler`);
      // Two waves of 44px still have the names of the parts on them.
      assert.ok(waves >= (look.four ? 72 : 100) - 0.5, `${nameOf(look, size)}: ${waves} for the waves`);
    }
  }
});

test("a deck is as tall as what is on it", () => {
  for (const look of LOOKS) {
    for (const size of sizes) {
      const row = windowRows(look, size)[2];
      const deck = look.four ? (row - num(parts(look, false).decks, "gap", size)) / 2 : row;
      for (const gridEditor of [false, true]) {
        const needs = deckNeeds(look, gridEditor, size);
        // The usual deck is 1px short: it is spread over the gaps.
        assert.ok(deck >= needs - 1, `${nameOf(look, size)}${gridEditor ? ", tempo editor" : ""}: ${deck} for ${needs}`);
      }
    }
  }
});

test("low windows leave fingers something to hit", () => {
  for (const look of LOOKS) {
    for (const size of sizes) {
      const p = parts(look, false);
      const least = look.four ? "min-height" : "height";
      const targets: [string, number][] = [
        ["pad", num(p.pad, least, size)],
        ["loop", num(look.four ? p.loopRow : p.loop, least, size)],
        ["stem", num(p.stem, "height", size)],
        ["play", num(p.big, "height", size)],
      ];
      for (const [name, height] of targets) assert.ok(height >= 22, `${nameOf(look, size)}: ${name} ${height}px`);
    }
  }
});

test("the common wave takes no height from two decks", () => {
  for (const look of PLAIN.filter((l) => !l.four)) for (const size of sizes) assert.equal(windowRows({ ...look, rhythm: true }, size)[2], windowRows(look, size)[2], nameOf(look, size));
});

test("the waves are tall enough to be read, or make way for the common one", () => {
  // What the strip has inside decides: `@container waves (max-height: …)`.
  const hides = (four: boolean) => {
    const rule = new RegExp(`@container waves \\(max-height: (\\d+)px\\) \\{\\s*${four ? "\\.wave-strip\\.four\\.with-rhythm" : "\\.wave-strip\\.with-rhythm"} > \\.wave-row \\{\\s*display: none`).exec(css);
    assert.ok(rule, "a rule for it");
    return Number(rule[1]);
  };
  const seen = new Set<string>();
  for (const plain of PLAIN) {
    const look = { ...plain, rhythm: true };
    const p = parts(look, false);
    const limit = hides(look.four);
    for (const size of sizes) {
      assert.match(style(p.strip, "container", size)!, /^waves \/ size$/);
      const inside = windowRows(look, size)[1] - 2 * num(p.strip, "padding", size);
      const gap = num(p.strip, "gap", size);
      const alone = inside <= limit;
      const count = alone ? 0 : look.four ? 4 : 2;
      const grow = (el: El) => Number(style(el, "flex-grow", size) ?? split(style(el, "flex", size)!, / /)[0]);
      const [common, each] = [grow(p.common), grow(p.wave)];
      // «flex: 1 1 0»: shares of all there is but the gaps.
      const share = (inside - count * gap) / (common + count * each);
      const [head] = split(style(p.common, "grid-template-rows", size)!, / /).map((v) => (v.endsWith("px") ? px(v, size) : 0));
      const canvas = share * common - head - num(p.common, "gap", size);
      assert.ok(canvas >= 32, `${nameOf(look, size)}: ${canvas} for the common wave`);
      if (count) assert.ok(share * each >= (look.four ? 18 : 24), `${nameOf(look, size)}: ${share * each} for a deck's`);
      seen.add(`${look.four} ${alone}`);
    }
  }
  assert.equal(seen.size, 4, "both ways, with two decks and with four");
});

test("«Обычный» at its usual size is as ever", () => {
  const size = { w: 1440, h: 900 };
  assert.deepEqual(windowRows({ layout: "normal", four: false }, size), [40, 148, 440, 248]);
  const p = parts({ layout: "normal", four: false }, false);
  assert.deepEqual([p.overview, p.pad, p.loop, p.fx, p.stem, p.big].map((el) => num(el, "height", size)), [40, 30, 26, 40, 24, 44]);
});

test("effects make way only in the lowest windows with four decks", () => {
  for (const look of LOOKS) {
    for (const size of sizes) {
      const p = parts(look, false);
      assert.equal(style(p.rack, "display", size) === "none", look.four && size.h < 720, nameOf(look, size));
      assert.notEqual(style(p.masterRack, "display", size), "none", `${nameOf(look, size)}: MASTER FX`);
    }
  }
});

// The tags of what a track has besides its sound; two of them are buttons.
test("the tags of a deck are not cut off in the narrowest window", () => {
  const size = { w: minWidth, h: minHeight };
  const { artist } = parts({ layout: "normal", four: false }, false);
  assert.equal(style(artist, "display", size), "flex");
  assert.equal(style({ parent: artist, classes: ["deck-artist"] }, "min-width", size), "0", "the name gives way");
  const tag: El = { parent: artist, classes: ["media-tag"] };
  assert.equal(style(tag, "flex", size), "none");
  // There they are signs, and all four go in with room for some of the name
  // (the title's width was measured in WebKit, with two decks and with four).
  const narrow = /@container deck-title \(max-width: (\d+)px\) \{((?:[^{}]+\{[^{}]*\})+)\s*\}/.exec(css)!;
  const title = 128;
  assert.ok(Number(narrow[1]) >= title);
  assert.match(narrow[2], /\.media-tag span \{\s*display: none/);
  const margin = Number(/\.media-tag \{\s*margin-left: (\d+)px/.exec(narrow[2])![1]);
  const sign = Number(/viewBox="0 0 12 12" width="(\d+)"/.exec(read("./video/VideoPanel.tsx"))![1]);
  const one = sign + 2 * num(tag, "padding", size, 1) + 2 + margin;
  assert.ok(4 * one <= title - 24, `${4 * one} of ${title}`);
});
