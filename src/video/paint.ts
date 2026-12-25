// The words over the picture painted onto a canvas: a recording has no page
// to show them on. The same look as `.vo-lyrics`, `.vo-title`, `.vo-singers`
// and `.vo-message` in styles.css: whoever changes the one changes the other.
// It knows only the canvas it is given: tested with node.

/** One of the things over the picture; it fades from when it was switched. */
interface Part {
  on: boolean;
  /** Ms, by the frame's clock. */
  since: number;
}

/** What the words on the screen are now (stage.ts decides). */
export interface Caption {
  lyrics: Part & { now: string; next: string; /** Of the line, 0…1. */ sung: number };
  title: Part & { singer: string; artist: string; name: string };
  /** Who sings next. */
  singers: Part & { rows: { name: string; song: string }[]; more: number };
  message: Part & { text: string };
}

export const noCaption = (): Caption => {
  const off: Part = { on: false, since: -1e9 };
  return {
    lyrics: { ...off, now: "", next: "", sung: 0 },
    title: { ...off, singer: "", artist: "", name: "" },
    singers: { ...off, rows: [], more: 0 },
    message: { ...off, text: "" },
  };
};

/** How long each takes to come and to go, ms. */
const FADE: Record<keyof Caption, number> = { lyrics: 300, title: 600, singers: 600, message: 500 };
const clamp = (v: number) => Math.max(0, Math.min(1, v));
const way = (p: Part, ms: number, now: number) => clamp((now - p.since) / ms);

/** Switch a part. Half way it turns back from where it is. */
export function turn(c: Caption, part: keyof Caption, on: boolean, now: number) {
  const p = c[part];
  if (p.on === on) return;
  p.since = now - (1 - way(p, FADE[part], now)) * FADE[part];
  p.on = on;
}

/** The curve named `ease`, that of every transition in the styles. */
export function ease(p: number): number {
  if (p <= 0 || p >= 1) return clamp(p);
  const bezier = (a: number, b: number, t: number) => 3 * a * t * (1 - t) ** 2 + 3 * b * t * t * (1 - t) + t ** 3;
  let [lo, hi] = [0, 1];
  for (let i = 0; i < 20; i++) {
    const mid = (lo + hi) / 2;
    if (bezier(0.25, 0.25, mid) < p) lo = mid;
    else hi = mid;
  }
  return bezier(0.1, 1, lo);
}

/** How much of a part is seen, 0…1. */
export function seen(c: Caption, part: keyof Caption, now: number): number {
  const k = ease(way(c[part], FADE[part], now));
  return c[part].on ? k : 1 - k;
}

/** The text in lines no longer than `width`, by words; its own line ends
 * stay. A word that is longer is broken. */
export function wrap(measure: (s: string) => number, text: string, width: number): string[] {
  if (!text.trim()) return [];
  const out: string[] = [];
  for (const row of text.split("\n")) {
    let line = "";
    for (const word of row.split(/\s+/).filter(Boolean)) {
      const longer = line ? `${line} ${word}` : word;
      if (measure(longer) <= width) {
        line = longer;
        continue;
      }
      if (line) out.push(line);
      let rest = [...word];
      while (rest.length > 1 && measure(rest.join("")) > width) {
        let n = 1;
        while (n < rest.length - 1 && measure(rest.slice(0, n + 1).join("")) <= width) n++;
        out.push(rest.slice(0, n).join(""));
        rest = rest.slice(n);
      }
      line = rest.join("");
    }
    out.push(line);
  }
  return out;
}

/** One line cut to the width, with an ellipsis. */
export function cut(measure: (s: string) => number, text: string, width: number): string {
  if (measure(text) <= width) return text;
  const all = [...text];
  let [lo, hi] = [0, all.length];
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (measure(`${all.slice(0, mid).join("")}…`) <= width) lo = mid;
    else hi = mid - 1;
  }
  return `${all.slice(0, lo).join("")}…`;
}

interface Style {
  size: number;
  weight: number;
  color: string;
  /** The line's height by the letters'; none: the font's own. */
  line?: number;
  /** Between the letters, px. */
  spacing?: number;
}

/** Lines of one style, measured. */
interface Block {
  lines: string[];
  style: Style;
  w: number;
  h: number;
  /** One line's height, and where its letters stand in it. */
  line: number;
  base: number;
}

/** What the words are written with: the canvas, the letters' size, the font. */
interface Pen {
  x: CanvasRenderingContext2D;
  em: number;
  font: string;
}

function take({ x, font }: Pen, { size, weight, spacing = 0 }: Style) {
  x.font = `${weight} ${size}px ${font}`;
  // (An old system's canvas does not know it: the letters stand closer.)
  if ("letterSpacing" in x) x.letterSpacing = `${spacing}px`;
}

function block(pen: Pen, text: string, style: Style, width: number, whole = false): Block {
  take(pen, style);
  const measure = (s: string) => pen.x.measureText(s).width;
  const lines = whole ? (text ? [cut(measure, text, width)] : []) : wrap(measure, text, width);
  const m = pen.x.measureText("x");
  const own = m.fontBoundingBoxAscent + m.fontBoundingBoxDescent;
  const line = style.line ? style.line * style.size : own;
  // (With a line that had to be broken or cut the box is as wide as it may be,
  // as on the page.)
  const w = Math.min(width, Math.max(0, ...(whole ? [text] : text.split("\n")).map(measure)));
  return { lines, style, w, h: lines.length * line, line, base: (line - own) / 2 + m.fontBoundingBoxAscent };
}

function shadow(x: CanvasRenderingContext2D, dy: number, blur: number, alpha: number) {
  x.shadowColor = `rgba(0, 0, 0, ${alpha})`;
  x.shadowOffsetY = dy;
  x.shadowBlur = blur;
}

/** `at`: the left edge, or the middle of centred lines. */
function write(pen: Pen, b: Block, at: number, top: number, align: "left" | "center" = "left", color = b.style.color) {
  take(pen, b.style);
  pen.x.textAlign = align;
  pen.x.textBaseline = "alphabetic";
  pen.x.fillStyle = color;
  b.lines.forEach((line, i) => pen.x.fillText(line, at, top + i * b.line + b.base));
}

/** All the words of this moment over a picture of `w` × `h`. */
export function paintCaption(x: CanvasRenderingContext2D, c: Caption, w: number, h: number, now: number, font = "sans-serif"): void {
  // (The page's letters are of this size too: see Stage.fitCanvas.)
  const pen: Pen = { x, em: h / 20, font };
  const parts = { lyrics: paintLyrics, title: paintTitle, singers: paintSingers, message: paintMessage };
  for (const part of Object.keys(parts) as (keyof Caption)[]) {
    const k = seen(c, part, now);
    if (!k) continue;
    x.save();
    x.globalAlpha = k;
    parts[part](pen, c, w, h, k);
    x.restore();
  }
}

function paintLyrics(pen: Pen, { lyrics }: Caption, w: number, h: number) {
  const { x, em } = pen;
  const [left, width] = [w * 0.04, w * 0.92];
  const now = block(pen, lyrics.now, { size: em * 1.5, weight: 800, color: "#ffffff", line: 1.25 }, width);
  const next = block(pen, lyrics.next, { size: em, weight: 600, color: "rgba(255, 255, 255, 0.6)" }, width);
  const nextTop = h * 0.93 - next.h;
  const top = nextTop - em * 0.3 - now.h;
  // What is sung is counted across the whole width, as on the page.
  const sung = clamp(lyrics.sung);
  const edge = sung === 0 ? 0 : sung === 1 ? w : left + width * sung;
  const side = (from: number, to: number, color: string) => {
    if (to <= from || !now.lines.length) return;
    x.save();
    x.beginPath();
    x.rect(from, 0, to - from, h);
    x.clip();
    shadow(x, now.style.size * 0.06, now.style.size * 0.12, 0.9);
    write(pen, now, w / 2, top, "center", color);
    x.restore();
  };
  side(0, edge, "#ffd84a");
  side(edge, w, now.style.color);
  shadow(x, em * 0.06, em * 0.12, 0.9);
  write(pen, next, w / 2, nextTop, "center");
}

function paintTitle(pen: Pen, { title }: Caption, w: number, h: number, k: number) {
  const { x, em } = pen;
  const [padX, padY, bar] = [em * 0.7, em * 0.4, em * 0.18];
  const room = w * 0.7 - padX * 2 - bar;
  const rows = [
    block(pen, title.singer && `Поёт: ${title.singer}`, { size: em * 0.8, weight: 800, color: "#ff7ab8" }, room),
    block(pen, title.artist, { size: em * 0.7, weight: 600, color: "rgba(255, 255, 255, 0.75)" }, room),
    block(pen, title.name, { size: em, weight: 800, color: "#fff" }, room),
  ];
  const left = w * 0.04 - em * 0.6 * (1 - k);
  let y = h * 0.06;
  const height = rows.reduce((sum, r) => sum + r.h, padY * 2);
  x.fillStyle = "rgba(0, 0, 0, 0.55)";
  x.fillRect(left, y, Math.max(...rows.map((r) => r.w)) + padX * 2 + bar, height);
  x.fillStyle = "#9b7bff";
  x.fillRect(left, y, bar, height);
  y += padY;
  for (const r of rows) {
    write(pen, r, left + bar + padX, y);
    y += r.h;
  }
}

function paintSingers(pen: Pen, { singers }: Caption, w: number, h: number, k: number) {
  const { x, em } = pen;
  const [padX, bar] = [em * 0.8, em * 0.18];
  const room = w * 0.42 - padX * 2 - bar;
  const pink = "#ff7ab8";
  const rows: { b: Block; gap: number }[] = [{ b: block(pen, "СЛЕДУЮЩИЕ ПЕВЦЫ", { size: em * 0.6, weight: 800, color: pink, spacing: em * 0.6 * 0.08 }, room), gap: 0 }];
  singers.rows.forEach(({ name, song }, i) => {
    rows.push({ b: block(pen, name, { size: em * (i ? 0.8 : 1), weight: 800, color: "#fff" }, room, true), gap: em * 0.35 });
    rows.push({ b: block(pen, song, { size: em * 0.6, weight: 400, color: "rgba(255, 255, 255, 0.7)" }, room, true), gap: 0 });
  });
  if (singers.more > 0) rows.push({ b: block(pen, `и ещё ${singers.more}`, { size: em * 0.55, weight: 400, color: "rgba(255, 255, 255, 0.6)" }, room), gap: em * 0.22 });
  const width = Math.max(...rows.map((r) => r.b.w)) + padX * 2 + bar;
  const height = rows.reduce((sum, r) => sum + r.gap + r.b.h, em * 1.1);
  const left = w * 0.96 - width + em * 0.6 * (1 - k);
  let y = h * 0.16;
  x.fillStyle = "rgba(0, 0, 0, 0.6)";
  x.fillRect(left, y, width, height);
  x.fillStyle = pink;
  x.fillRect(left + width - bar, y, bar, height);
  y += em * 0.5;
  for (const { b, gap } of rows) {
    write(pen, b, left + padX, y + gap);
    y += gap + b.h;
  }
}

function paintMessage(pen: Pen, { message }: Caption, w: number, h: number, k: number) {
  const { x } = pen;
  const size = pen.em * 1.6;
  const [left, width] = [w * 0.08, w * 0.84];
  const b = block(pen, message.text, { size, weight: 800, color: "#fff", line: 1.25 }, width - size * 1.6);
  const height = b.h + size;
  // It grows a little as it comes.
  const scale = 0.96 + 0.04 * k;
  x.translate(w / 2, h / 2);
  x.scale(scale, scale);
  x.translate(-w / 2, -h / 2);
  const band = x.createLinearGradient(left, 0, left + width, 0);
  for (const [at, alpha] of [[0, 0], [0.15, 0.55], [0.85, 0.55], [1, 0]]) band.addColorStop(at, `rgba(0, 0, 0, ${alpha})`);
  x.fillStyle = band;
  x.fillRect(left, (h - height) / 2, width, height);
  shadow(x, size * 0.06, size * 0.16, 0.95);
  write(pen, b, w / 2, (h - height) / 2 + size / 2, "center");
}
