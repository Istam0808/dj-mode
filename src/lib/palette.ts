// The theme's colours for canvases, which cannot use CSS variables: one
// object, filled from the page's variables when the theme changes. Before
// that (and in tests) it holds «Ночь».
import { luminance, readHex, rgbOf } from "./look.ts";

/** Token of themes.css → its value in «Ночь» (styles.test.ts compares). */
export const NIGHT: Readonly<Record<string, string>> = {
  "wave-bg": "#0c0f15",
  "wave-line": "#2a3140",
  "wave-low": "#4f6bff",
  "wave-mid": "#ff9a3c",
  "wave-high": "#eaf2ff",
  "deck-a": "#35c8ff",
  "deck-b": "#ff9f2e",
  "deck-c": "#4ee6b0",
  "deck-d": "#ff6fa8",
  ink: "#ffffff",
  shadow: "#000000",
  green: "#3ee08f",
  red: "#ff4d5e",
  yellow: "#ffc23d",
  mix: "#ffd23d",
  "part-grey": "#5b6577",
  "part-break": "#8a6cff",
  ruler: "#9aa3b5",
  "ruler-2": "#a990ff",
  anchor: "#ffb547",
  "jog-1": "#272c37",
  "jog-2": "#14171e",
  "jog-label": "#0d1016",
};

export interface Palette {
  /** Goes up with every change: part of the key of pictures drawn ahead. */
  rev: number;
  /** Dark lines on a light ground: data colours are too pale for text here. */
  light: boolean;
  waveBg: string;
  waveLine: string;
  /** Low, mid, high. */
  bands: string[];
  /** By deck. */
  deck: string[];
  ink: string;
  green: string;
  red: string;
  yellow: string;
  mix: string;
  partGrey: string;
  partBreak: string;
  ruler: string;
  ruler2: string;
  anchor: string;
  jog1: string;
  jog2: string;
  jogLabel: string;
  /** The same colours see-through: `inkA[12]` is 12 %. Ready strings, so a
   * frame makes none. */
  inkA: string[];
  waveBgA: string[];
  shadowA: string[];
  greenA: string[];
  redA: string[];
  mixA: string[];
}

function alphas(hex: string): string[] {
  const c = rgbOf(hex).join(",");
  return Array.from({ length: 101 }, (_, a) => `rgba(${c},${a / 100})`);
}

/** The palette's fields from a theme's tokens. */
export function paletteOf(get: (token: string) => string): Omit<Palette, "rev"> {
  return {
    light: luminance(get("wave-bg")) > luminance(get("ink")),
    waveBg: get("wave-bg"),
    waveLine: get("wave-line"),
    bands: [get("wave-low"), get("wave-mid"), get("wave-high")],
    deck: [get("deck-a"), get("deck-b"), get("deck-c"), get("deck-d")],
    ink: get("ink"),
    green: get("green"),
    red: get("red"),
    yellow: get("yellow"),
    mix: get("mix"),
    partGrey: get("part-grey"),
    partBreak: get("part-break"),
    ruler: get("ruler"),
    ruler2: get("ruler-2"),
    anchor: get("anchor"),
    jog1: get("jog-1"),
    jog2: get("jog-2"),
    jogLabel: get("jog-label"),
    inkA: alphas(get("ink")),
    waveBgA: alphas(get("wave-bg")),
    shadowA: alphas(get("shadow")),
    greenA: alphas(get("green")),
    redA: alphas(get("red")),
    mixA: alphas(get("mix")),
  };
}

export const pal: Palette = { rev: 0, ...paletteOf((t) => NIGHT[t]) };

/** Take the colours the page has now. */
export function readPalette(): void {
  const css = getComputedStyle(document.documentElement);
  // The build shortens "#ffffff" to "#fff": back to six digits.
  Object.assign(pal, paletteOf((t) => readHex(css.getPropertyValue(`--${t}`)) ?? NIGHT[t]));
  pal.rev++;
}
