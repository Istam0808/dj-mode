// Themes work only while every colour of the window is a variable of
// themes.css. This keeps it so: a colour written straight into the styles
// or a component would stay the same in every theme.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { BASES, contrast, FONT_MAX, FONT_MIN, inUse, TOKENS, type BaseTheme } from "./lib/look.ts";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8").replace(/\r\n/g, "\n");
const uncomment = (s: string) => s.replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, " "));

const themes = read("./themes.css");
const styles = read("./styles.css");
const layouts = read("./layouts.css");

const PIN = "/* pinned: output";
const END = "/* end pinned */";
const pinned = styles.slice(styles.indexOf(PIN), styles.indexOf(END));
const open = styles.replace(pinned, "");

const NAMED = "white|black|red|green|blue|yellow|orange|purple|pink|cyan|magenta|gray|grey|silver|gold|brown|navy|teal|lime|maroon|olive|aqua|fuchsia|violet|indigo|crimson|tomato|coral|salmon|khaki";
const LITERAL = new RegExp(`#[0-9a-f]{3,8}\\b|\\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\\(|(?<![\\w-])(?:${NAMED})(?![\\w-])`, "i");

/** Declarations: the selector they stand under, property and value. */
function declarations(css: string): { selector: string; prop: string; value: string }[] {
  const out: { selector: string; prop: string; value: string }[] = [];
  for (const [, selector, body] of uncomment(css).matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    for (const d of body.split(";")) {
      const at = d.indexOf(":");
      if (at > 0) out.push({ selector: selector.trim().replace(/\s+/g, " "), prop: d.slice(0, at).trim(), value: d.slice(at + 1).trim().replace(/\s+/g, " ") });
    }
  }
  return out;
}

const tokensOf = (id: BaseTheme): Record<string, string> => {
  const at = themes.indexOf(`[data-theme="${id}"]`);
  assert.ok(at >= 0, `no theme ${id}`);
  const body = uncomment(themes).slice(themes.indexOf("{", at) + 1, themes.indexOf("}", at));
  return Object.fromEntries([...body.matchAll(/--([\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
};

test("the styles have no colours of their own", () => {
  // A QR code is read by cameras, a film stands on black, and a mask knows
  // only see-through and not.
  const allowed = new Set([".remote-qr|background|#fff", ".video-preview|background|#000"]);
  const bad: string[] = [];
  for (const [file, css] of [["styles.css", open], ["layouts.css", layouts]] as const) {
    const all = declarations(css);
    assert.ok(all.length > 100, `${file} was read`);
    for (const { selector, prop, value } of all) {
      if (!LITERAL.test(value.replace(/var\(--[\w-]+/g, "var("))) continue;
      if (allowed.has(`${selector}|${prop}|${value}`) || /^(-webkit-)?mask-image$/.test(prop)) continue;
      bad.push(`${file}: ${selector} { ${prop}: ${value} }`);
    }
  }
  assert.deepEqual(bad, []);
});

test("the picture on the screen and the singer's words have no theme", () => {
  assert.ok(styles.includes(PIN) && styles.includes(END));
  const all = declarations(pinned);
  assert.ok(all.length > 150, `${all.length} declarations between the marks`);
  for (const { selector, prop, value } of all) {
    for (const [, name] of value.matchAll(/var\(--([\w-]+)/g)) assert.ok(["font-num", "font-ui", "sung", "w"].includes(name), `${selector} { ${prop}: ${value} }`);
  }
  // Everything the output windows show has its rules between the marks: no
  // rule elsewhere names a class of theirs, not even to move it. (Another
  // panel's class of the same name would reach the singer's screen too.)
  const code = ["stage.ts", "overlayLayer.ts", "singerScreen.ts", "VideoOutput.tsx", "VideoStage.tsx"].map((f) => read(`./video/${f}`)).join("\n");
  const theirs = new Set([...code.matchAll(/["'`\s]((?:vo|sg|video|singer)-[a-z-]+)(?=["'`\s])/g)].map((m) => m[1]));
  for (const known of ["vo-name", "vo-singer-row", "sg-cur", "sg-next-line", "sg-progress", "vo-layer", "vo-item", "video-stage", "video-hint", "singer-screen"]) assert.ok(theirs.has(known), known);
  const outside = [...declarations(open), ...declarations(layouts)].filter((d) => [...d.selector.matchAll(/\.([\w-]+)/g)].some((m) => theirs.has(m[1])));
  assert.deepEqual(outside, []);
  // They load this same page: nothing may give them a theme.
  assert.match(read("./main.tsx"), /if \(label === "main"\) bootLook\(\);/);
});

test("each theme sets every token, as six digits", () => {
  for (const { id } of BASES) {
    const t = tokensOf(id);
    assert.deepEqual(Object.keys(t).sort(), [...TOKENS].sort(), id);
    for (const [k, v] of Object.entries(t)) assert.match(v, /^#[0-9a-f]{6}$/, `${id} ${k}`);
  }
  // A window without a theme (the output) is in the first one.
  assert.match(themes, /:root,\n\[data-theme="night"\] \{/);
});

test("every variable used is set somewhere", () => {
  // Set by components (and by theme.ts) on their elements.
  const sources = ["components", "video", "lib"].flatMap((dir) =>
    readdirSync(new URL(`./${dir}/`, import.meta.url))
      .filter((f) => /\.tsx?$/.test(f) && !f.endsWith(".test.ts"))
      .map((f) => read(`./${dir}/${f}`)),
  );
  const code = sources.join("\n");
  const set = new Set([...`${themes}${styles}${layouts}`.matchAll(/(?:^|[\s;{])--([\w-]+)\s*:/g)].map((m) => m[1]));
  for (const [, name] of code.matchAll(/["'`]--([\w-]+)["'`]/g)) set.add(name);
  const missing = new Set<string>();
  // One with a fallback may be missing.
  for (const text of [uncomment(themes), uncomment(styles), uncomment(layouts), code]) for (const [, name] of text.matchAll(/var\(--([\w-]+)\)/g)) if (!set.has(name)) missing.add(name);
  assert.deepEqual([...missing], []);
});

test("every theme can be read", () => {
  const bad: string[] = [];
  for (const { id } of BASES) {
    const t = tokensOf(id);
    const need = (fg: string, bg: string, min: number) => {
      const c = contrast(t[fg], t[bg]);
      if (c < min) bad.push(`${id}: ${fg} on ${bg} is ${c.toFixed(2)}, ${min} needed`);
    };
    for (const bg of ["bg", "panel", "selected"]) need("text", bg, 7);
    for (const bg of ["panel", "panel-2"]) need("muted", bg, id === "contrast" ? 7 : 4.5);
    for (const bg of ["deck-a", "deck-b", "deck-c", "deck-d", "green", "red", "yellow", "mix"]) need("on-accent", bg, 4.5);
    for (const d of ["deck-a", "deck-b", "deck-c", "deck-d"]) need(d, "wave-bg", 4.5);
    if (id === "contrast") need("line", "panel", 3);
    // Scroll bars, where they are to be found at a glance.
    if (id === "contrast" || id === "day") need("dim", "panel", 3);
  }
  assert.deepEqual(bad, []);
  const thumb = declarations(layouts).find((d) => d.selector.endsWith("::-webkit-scrollbar-thumb"));
  assert.deepEqual(thumb, { selector: ':is([data-theme="day"], [data-theme="contrast"]) ::-webkit-scrollbar-thumb', prop: "background", value: "var(--dim)" });
});

test("times in the library fit their columns in every font size", () => {
  const width = (name: string, font: number): number => {
    const value = declarations(styles).find((d) => d.selector === ".tracks" && d.prop === name)?.value;
    assert.ok(value, name);
    return new Function("max", `return ${value.replaceAll("var(--lib-font)", String(font)).replaceAll("calc", "").replaceAll("px", "")}`)(Math.max);
  };
  // A digit of the widest of the fonts takes 0.62 of its size.
  for (let font = FONT_MIN; font <= FONT_MAX; font++) {
    assert.ok(width("--col-pos", font) >= "23:59".length * 0.62 * (font - 2), `when it was played, ${font}px`);
    assert.ok(width("--col-time", font) >= "100:00".length * 0.62 * (font - 1), `a long mix, ${font}px`);
  }
  assert.deepEqual([width("--col-pos", 13), width("--col-time", 13)], [40, 56], "as ever at 13px");
  // Head and rows alike.
  for (const [table, columns] of [["", ["--col-time"]], [".tracks.numbered ", ["--col-pos", "--col-time"]]] as const) {
    const grid = declarations(styles).find((d) => d.selector === `${table}.tracks-head, ${table}.tr` && d.prop === "grid-template-columns");
    for (const c of columns) assert.ok(grid?.value.includes(`var(${c})`), `${table}${c}`);
  }
});

test("components take their colours from the theme", () => {
  // What is the same in every theme: the colours of hot cues and of mix
  // points (they mean something), ink on such a colour, the QR code.
  const data: Record<string, RegExp> = {
    "waveDraw.ts": /^(export const ON_DATA = |  "#[0-9a-f]{6}",$)/,
    "PoiEditor.tsx": /^const MIX_(IN|OUT) = /,
    "Controllers.tsx": /renderSVG\(/,
  };
  const bad: string[] = [];
  for (const f of readdirSync(new URL("./components/", import.meta.url)).filter((f) => /\.tsx?$/.test(f) && !f.endsWith(".test.ts"))) {
    for (const [i, line] of read(`./components/${f}`).split("\n").entries()) {
      if (!line.trim().startsWith("//") && /["'`][^"'`]*(#[0-9a-f]{6}\b|#[0-9a-f]{3}\b|rgba?\(|hsla?\()/i.test(line) && !data[f]?.test(line)) bad.push(`${f}:${i + 1}: ${line.trim()}`);
    }
  }
  assert.deepEqual(bad, []);
});

test("pictures drawn ahead are drawn anew in another theme", () => {
  for (const f of readdirSync(new URL("./components/", import.meta.url)).filter((f) => /\.tsx?$/.test(f) && !f.endsWith(".test.ts"))) {
    const code = read(`./components/${f}`);
    if (/createElement\("canvas"\)|new OffscreenCanvas/.test(code)) assert.match(code, /\.rev !== pal\.rev/, f);
  }
  assert.match(read("./components/Overview.tsx"), /createElement\("canvas"\)/);
});

test("the theme editor can be read whatever the draft, and leaves no trace", () => {
  const code = read("./components/ThemeEditor.tsx");
  // In the base's colours, not in the draft's; its text too.
  assert.match(code, /<aside className="theme-editor" data-theme=\{draft\.base\}/);
  const rule = Object.fromEntries(declarations(layouts).filter((d) => d.selector === ".theme-editor").map((d) => [d.prop, d.value]));
  assert.equal(rule.color, "var(--text)");
  // Closed without saving: the saved look comes back.
  assert.match(code, /useEffect\(\(\) => \(\) => applyLook\(useStore\.getState\(\)\.look\), \[\]\);/);
  // Windows open over it, with their close buttons.
  const backdrop = declarations(styles).find((d) => d.selector === ".modal-backdrop" && d.prop === "z-index");
  assert.ok(Number(rule["z-index"]) < Number(backdrop?.value), `${rule["z-index"]} under ${backdrop?.value}`);
});

test("«Просто» asks look.ts what is in use", () => {
  // The conditions are tested there; one written into a component is not.
  const never = ["jump", "padParams"];
  const asked = new Set<string>();
  const bad: string[] = [];
  for (const f of readdirSync(new URL("./components/", import.meta.url)).filter((f) => f.endsWith(".tsx"))) {
    for (const [, args] of read(`./components/${f}`).matchAll(/\bshows\((.*)/g)) {
      const [, part, state] = /^[\w.]+, "(\w+)", (inUse\.\w+(?=\()|false(?=\)))/.exec(args) ?? [];
      if (part) asked.add(part);
      if (!part || state !== (never.includes(part) ? "false" : `inUse.${part}`)) bad.push(`${f}: shows(${args}`);
    }
  }
  assert.deepEqual(bad, []);
  assert.deepEqual([...asked].sort(), [...Object.keys(inUse), ...never].sort());
});

test("the page takes its theme before it is drawn", () => {
  const html = read("../index.html");
  const script = /<script>([\s\S]*?)<\/script>/.exec(html);
  assert.ok(script, "an inline script");
  for (const later of ["<link", 'type="module"', "<title", "<body"]) assert.ok(html.indexOf(later) < 0 || script.index < html.indexOf(later), `before ${later}`);
  const run = (look: unknown) => {
    const seen: string[] = [];
    const root = { setAttribute: (k: string, v: string) => seen.push(`${k}=${v}`), style: { setProperty: (k: string, v: string) => seen.push(`${k}:${v}`) } };
    new Function("window", "document", script[1])({ __DJ_LOOK__: look }, { documentElement: root });
    return seen;
  };
  assert.deepEqual(run({ base: "day", vars: { bg: "#ffffff", "deck-a": "#112233" } }), ["data-theme=day", "--bg:#ffffff", "--deck-a:#112233"]);
  assert.deepEqual(run({ base: "amber", vars: {} }), ["data-theme=amber"]);
  assert.deepEqual(run(undefined), [], "the output windows");
});
