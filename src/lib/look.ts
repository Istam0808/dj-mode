// How the window looks: the tokens of a theme, how the ones the user does
// not pick are worked out, and what each layout shows. No DOM and no Tauri
// here (theme.ts has those), so all of it is tested.
import type { CastStatus, ColorFx, CrossfaderCurve, DeckSnapshot, EngineSnapshot, SamplerSnapshot } from "./types.ts";

export type Layout = "simple" | "normal" | "live";
export type BaseTheme = "night" | "contrast" | "day" | "amber";

export interface LookSettings {
  /** A built-in theme or a user theme's id. */
  theme: string;
  /** The built-in theme under it (a built-in one is its own). */
  base: BaseTheme;
  /** All colours of a user theme, worked out; empty for a built-in one. */
  vars: Record<string, string>;
  layout: Layout;
  /** Size of the library's font, px. */
  libraryFont: number;
  clock: "system" | "24" | "12";
}

/** A user's theme, as its file has it. */
export interface Theme {
  djModeTheme: 1;
  id: string;
  name: string;
  base: BaseTheme;
  /** Only what differs from the base. */
  colors: Record<string, string>;
}

export const BASES: readonly { id: BaseTheme; label: string }[] = [
  { id: "night", label: "Ночь" },
  { id: "contrast", label: "Контраст" },
  { id: "day", label: "День" },
  { id: "amber", label: "Янтарь" },
];

/** In the order `next` goes through them. */
export const LAYOUTS: readonly { id: Layout; label: string; hint: string }[] = [
  { id: "simple", label: "Просто", hint: "Две деки и самое нужное. Что включено, остаётся на виду." },
  { id: "normal", label: "Обычный", hint: "Всё под рукой." },
  { id: "live", label: "Выступление", hint: "Волны крупнее, отступы меньше, на деке два ряда пэдов." },
];

export const FONT_MIN = 11;
export const FONT_MAX = 18;

export const DEFAULT_LOOK: LookSettings = { theme: "night", base: "night", vars: {}, layout: "normal", libraryFont: 13, clock: "system" };

/** Every colour of a theme, without the "--" (themes.css sets them all). */
export const TOKENS: readonly string[] = [
  "bg", "panel", "panel-2", "raised", "line",
  "text", "muted", "dim",
  "green", "red", "yellow",
  "deck-a", "deck-b", "deck-c", "deck-d",
  "on-accent", "ink", "shadow",
  "mix", "selected",
  "violet", "violet-text", "video", "video-text",
  "sampler", "pink", "orange", "orange-text",
  "knob", "knob-edge", "slot", "thumb-1", "thumb-2",
  "wave-bg", "wave-line", "wave-low", "wave-mid", "wave-high",
  "part-grey", "part-break", "ruler", "ruler-2", "anchor",
  "jog-1", "jog-2", "jog-label",
];

/** The colours of a theme and nothing else a file may name: `font-ui` would
 * reach the page as a variable too. */
const isToken = (name: string) => TOKENS.includes(name);

/** The colours the theme editor offers; the rest follow from them. */
export const MAIN: readonly { token: string; label: string }[] = [
  { token: "bg", label: "Фон" },
  { token: "panel", label: "Панели" },
  { token: "text", label: "Текст" },
  { token: "deck-a", label: "Дека A" },
  { token: "deck-b", label: "Дека B" },
  { token: "deck-c", label: "Дека C" },
  { token: "deck-d", label: "Дека D" },
  { token: "green", label: "Играет, включено" },
  { token: "red", label: "Запись, опасно" },
  { token: "yellow", label: "Внимание" },
  { token: "wave-low", label: "Волна: низ" },
  { token: "wave-mid", label: "Волна: середина" },
  { token: "wave-high", label: "Волна: верх" },
];

const isBase = (s: unknown): s is BaseTheme => BASES.some((b) => b.id === s);

/** "#1A2B3C", "1a2b3c" and "#abc" as "#1a2b3c"; null if it is no such colour. */
export function readHex(text: string): string | null {
  const m = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text.trim());
  if (!m) return null;
  const h = m[1].toLowerCase();
  return `#${h.length === 3 ? [...h].map((c) => c + c).join("") : h}`;
}

/** What the backend left for the page (`window.__DJ_LOOK__`), or whatever is
 * there in its place: unknown words become the defaults. */
export function cleanLook(raw: unknown): LookSettings {
  const r = (raw && typeof raw === "object" ? raw : {}) as Partial<Record<keyof LookSettings, unknown>>;
  const d = DEFAULT_LOOK;
  const theme = typeof r.theme === "string" && r.theme ? r.theme : d.theme;
  const own = !isBase(theme);
  const base = own ? (isBase(r.base) ? r.base : d.base) : theme;
  const vars: Record<string, string> = {};
  if (own && r.vars && typeof r.vars === "object") {
    for (const [k, v] of Object.entries(r.vars)) {
      const c = typeof v === "string" ? readHex(v) : null;
      if (c && isToken(k)) vars[k] = c;
    }
  }
  const font = typeof r.libraryFont === "number" && Number.isFinite(r.libraryFont) ? Math.round(r.libraryFont) : d.libraryFont;
  return {
    theme,
    base,
    vars,
    layout: LAYOUTS.find((l) => l.id === r.layout)?.id ?? d.layout,
    libraryFont: Math.max(FONT_MIN, Math.min(FONT_MAX, font)),
    clock: r.clock === "24" || r.clock === "12" ? r.clock : d.clock,
  };
}

// --------------------------------------------------------------- colour --

export type Rgb = [number, number, number];

export function rgbOf(hex: string): Rgb {
  const n = parseInt(hex.slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

/** `a` moved toward `b` by `t` (0…1). */
export function mixHex(a: string, b: string, t: number): string {
  const x = rgbOf(a);
  const y = rgbOf(b);
  return `#${x.map((v, i) => Math.round(v + (y[i] - v) * t).toString(16).padStart(2, "0")).join("")}`;
}

/** Relative luminance (WCAG 2). */
export function luminance(hex: string): number {
  const [r, g, b] = rgbOf(hex).map((v) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Contrast of two colours (WCAG 2): 1 … 21. */
export function contrast(a: string, b: string): number {
  const x = luminance(a);
  const y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Dark text on light panels. */
export const isLight = (vars: Record<string, string>) => luminance(vars.panel) > luminance(vars.text);

/** What the theme editor warns about: text on panels below this. */
export const MIN_CONTRAST = 4.5;

/** Text for filled buttons: the dark or the light one. */
const DARK = "#0a0c10";
const LIGHT = "#ffffff";

/**
 * All tokens of a user theme: its colours over the base's, and what depends
 * on them worked out anew. Tokens the theme gives itself stay as given, names
 * that are not tokens are left out; a theme that changes nothing is its base.
 */
export function derive(base: Record<string, string>, given: Record<string, string>): Record<string, string> {
  const colors = Object.fromEntries(Object.entries(given).filter(([t]) => isToken(t)));
  const v: Record<string, string> = { ...base, ...colors };
  const changed = (...tokens: string[]) => tokens.some((t) => t in colors && colors[t] !== base[t]);
  const put = (token: string, value: string) => {
    if (!(token in colors)) v[token] = value;
  };
  if (changed("bg", "panel", "text")) {
    const { bg, panel, text } = v;
    put("panel-2", mixHex(panel, text, 0.04));
    put("raised", mixHex(panel, text, 0.08));
    put("line", mixHex(panel, text, 0.14));
    // Quiet text, but not so quiet that it cannot be read.
    let t = 0.45;
    while (t > 0 && contrast(mixHex(text, panel, t), panel) < MIN_CONTRAST) t = Math.max(0, t - 0.05);
    put("muted", mixHex(text, panel, t));
    put("dim", mixHex(text, panel, 0.7));
    put("ink", text);
    put("wave-bg", mixHex(bg, panel, 0.4));
    put("jog-label", mixHex(bg, panel, 0.4));
    put("wave-line", v.line);
    put("knob", mixHex(panel, text, 0.12));
    put("jog-1", mixHex(panel, text, 0.12));
    put("thumb-1", mixHex(panel, text, 0.25));
    put("jog-2", mixHex(panel, text, 0.04));
    put("thumb-2", mixHex(panel, text, 0.12));
    put("slot", bg);
    put("knob-edge", bg);
  }
  if (changed("panel", "deck-a")) put("selected", mixHex(v.panel, v["deck-a"], 0.2));
  const accents = ["deck-a", "deck-b", "deck-c", "deck-d", "green"];
  if (changed(...accents)) {
    const worst = (c: string) => Math.min(...accents.map((a) => contrast(c, v[a])));
    put("on-accent", worst(DARK) >= worst(LIGHT) ? DARK : LIGHT);
  }
  return v;
}

// -------------------------------------------------------------- layouts --

/** What «Просто» puts away until it is in use. */
export type Part =
  | "fx"
  | "masterFx"
  | "stems"
  | "loops"
  | "jump"
  | "transportOpts"
  | "keyShift"
  | "padParams"
  | "colorFx"
  | "mixFx"
  | "scratch"
  | "curve"
  | "sampler"
  | "sandbox"
  | "cast"
  | "announce"
  | "schedule"
  | "midi"
  | "decks";

/** Whether the layout shows a part. What is on is never hidden: an effect
 * nobody can see is an effect nobody can switch off. */
export function shows(layout: Layout, _part: Part, inUse: boolean): boolean {
  return layout !== "simple" || inUse;
}

/** The filter's resonance until somebody turns it (as in the engine). */
export const RESONANCE = 0.2;

/** What counts as in use, for each part that comes back while it is. Here
 * and not in the components, so that it is tested. (`jump` and `padParams`
 * are never "on": «Просто» has no place for them.) */
export const inUse = {
  fx: (d: Pick<DeckSnapshot, "fxOn"> | undefined) => !!d?.fxOn.some(Boolean),
  /** Also while its panel is open. */
  masterFx: (s: Pick<EngineSnapshot, "masterFxOn"> | null, open: boolean) => open || !!s?.masterFxOn?.some(Boolean),
  stems: (gains: number[]) => gains.some((g) => g !== 1),
  loops: (d: Pick<DeckSnapshot, "loop" | "roll"> | undefined) => !!d && (!!d.loop?.active || d.roll != null),
  /** Whatever is not as it starts out. */
  transportOpts: (d: Pick<DeckSnapshot, "slip" | "keyLock" | "quantize">, vinyl: boolean) => d.slip || d.keyLock || !d.quantize || !vinyl,
  keyShift: (semitones: number) => semitones !== 0,
  /** The resonance is in the same menu, and the filter knob sounds with it. */
  colorFx: (c: { colorFx: ColorFx; resonance: number }) => c.colorFx !== "filter" || c.resonance !== RESONANCE,
  mixFx: (kind: string | null) => kind !== null,
  /** A pattern runs (or waits for the beat) on a deck, or the view is open. */
  scratch: (s: { decks: readonly { scratch?: unknown }[] } | null, open: boolean) => open || !!s?.decks.some((d) => d.scratch),
  curve: (curve: CrossfaderCurve) => curve !== "full",
  /** Sounding, recording or about to, or a sample being edited. */
  sampler: (s: Pick<SamplerSnapshot, "playing"> | undefined, recording: boolean, editing: boolean) => recording || editing || !!s?.playing.some(Boolean),
  sandbox: (s: Pick<EngineSnapshot, "sandbox"> | null) => s?.sandbox != null,
  cast: (c: Pick<CastStatus, "live">) => c.live,
  announce: (s: Pick<EngineSnapshot, "announce"> | null) => !!s?.announce?.playing,
  schedule: (v: { since: number | null } | null) => v?.since != null,
  midi: (devices: readonly unknown[]) => devices.length > 0,
  decks: (four: boolean) => four,
};

/** The layout named, or the one after `current`; null for an unknown name.
 * `held`: one of the lower two decks plays, so «Просто» would be refused,
 * and `next` goes past it instead of asking for it again and again. */
export function layoutFrom(current: Layout, name: string, held = false): Layout | null {
  if (name !== "next") return LAYOUTS.find((l) => l.id === name)?.id ?? null;
  const next = LAYOUTS[(LAYOUTS.findIndex((l) => l.id === current) + 1) % LAYOUTS.length].id;
  return held && next === "simple" ? layoutFrom(next, name) : next;
}

/** Height of a library row for its font size: 13 → 28. */
export const rowHeight = (font: number) => Math.round(font * 1.4 + 10);
