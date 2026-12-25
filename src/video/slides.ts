// Pictures of a folder on the screen, one coming over the other. The app says
// which (SlideView); here they are opened and drawn onto a canvas, whole and
// centred, on black. No Tauri here: the sums are tested with node.
import { plural } from "../lib/format.ts";
import type { SlideSettings, SlideView } from "../lib/types.ts";

/** "Менять через 4 …": the unit's name after the number. */
export const unitName = (unit: SlideSettings["unit"], n: number): string => (unit === "bars" ? plural(n, "такт", "такта", "тактов") : plural(n, "секунду", "секунды", "секунд"));

/** Where a picture of w × h goes on a screen of W × H: whole and centred. */
export function contain(w: number, h: number, W: number, H: number): { x: number; y: number; w: number; h: number } {
  if (!(w > 0) || !(h > 0)) return { x: 0, y: 0, w: 0, h: 0 };
  const k = Math.min(W / w, H / h);
  return { x: (W - w * k) / 2, y: (H - h * k) / 2, w: w * k, h: h * k };
}

/** How far the new picture has come over the old one, 0…1: `fade` seconds
 * from `since` (both times in ms). */
export function fadeAt(now: number, since: number, fade: number): number {
  if (!(fade > 0)) return 1;
  return Math.max(0, Math.min(1, (now - since) / (fade * 1000)));
}

/** How much smaller a picture is kept: no side longer than `most`. */
export const shrink = (w: number, h: number, most: number): number => Math.min(1, most / Math.max(1, w, h));

/** The file's name, for a message. */
const nameOf = (path: string) => path.split(/[\\/]/).pop() || path;

interface Kept {
  /** Drawn no larger than the screen needs; null until it is open (and if
   * it does not open). A photograph as it is takes 100 MB. */
  picture: HTMLCanvasElement | null;
}

export interface SlidesOptions {
  /** The longest side of the canvas, px. */
  most: number;
  /** An address the page may load the file from. */
  url(path: string): string;
  /** A picture did not open. */
  onBad(name: string): void;
}

export class Slides {
  /** What to show, in the screen's own proportions. */
  readonly canvas = document.createElement("canvas");
  private ctx = this.canvas.getContext("2d", { alpha: false })!;
  private opts: SlidesOptions;
  /** The current and the next picture, by path. */
  private kept = new Map<string, Kept>();
  private path: string | null = null;
  /** Told about already: a folder goes round and round. */
  private bad = new Set<string>();
  private shown: HTMLCanvasElement | null = null;
  /** The one it comes over, while it does. */
  private from: HTMLCanvasElement | null = null;
  private since = 0;
  /** The fade it began with: a change of the setting must not make it jump. */
  private fade = 0;
  private drawn = -1;

  constructor(opts: SlidesOptions) {
    this.opts = opts;
  }

  /** There is a picture to show. */
  get ready(): boolean {
    return !!this.path && (!!this.shown || !!this.kept.get(this.path)?.picture);
  }

  /** There is none yet, but it may still open. */
  get opening(): boolean {
    return !!this.path && !this.ready && !this.bad.has(this.path);
  }

  set(view: SlideView | null) {
    this.path = view?.path ?? null;
    const wanted = [view?.path, view?.next].filter((p): p is string => !!p);
    for (const path of this.kept.keys()) if (!wanted.includes(path)) this.kept.delete(path);
    for (const path of wanted) if (!this.kept.has(path)) this.open(path);
    if (!this.path) this.shown = this.from = null;
  }

  private open(path: string) {
    const kept: Kept = { picture: null };
    this.kept.set(path, kept);
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.src = this.opts.url(path);
    img.decode().then(
      () => {
        if (this.kept.get(path) === kept) kept.picture = this.smaller(img);
      },
      () => {
        if (this.kept.get(path) !== kept || this.bad.has(path)) return;
        this.bad.add(path);
        this.opts.onBad(nameOf(path));
      },
    );
  }

  private smaller(img: HTMLImageElement): HTMLCanvasElement {
    const k = shrink(img.naturalWidth, img.naturalHeight, this.opts.most);
    const c = document.createElement("canvas");
    c.width = Math.max(1, Math.round(img.naturalWidth * k));
    c.height = Math.max(1, Math.round(img.naturalHeight * k));
    const ctx = c.getContext("2d")!;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, c.width, c.height);
    return c;
  }

  /** Draws what is to be seen on a screen of `width` × `height`; whether that
   * is another picture than the last time. */
  draw(now: number, fade: number, width: number, height: number): boolean {
    const k = shrink(width, height, this.opts.most);
    const w = Math.max(2, Math.round(width * k));
    const h = Math.max(2, Math.round(height * k));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
      this.drawn = -1;
    }
    // The next one waits until this one is all there. One that did not open
    // is passed over: the picture before it stays.
    const next = this.path ? this.kept.get(this.path)?.picture : null;
    if (next && next !== this.shown && !this.from) {
      this.from = this.shown;
      this.shown = next;
      this.since = now;
      this.fade = fade;
      this.drawn = -1;
    }
    if (!this.shown) return false;
    const part = this.from ? fadeAt(now, this.since, this.fade) : 1;
    if (part === this.drawn) return false;
    this.drawn = part;
    if (part >= 1) this.from = null;
    const { ctx } = this;
    ctx.globalCompositeOperation = "source-over";
    ctx.globalAlpha = 1;
    ctx.fillStyle = "#000";
    ctx.fillRect(0, 0, w, h);
    // Added up, so that what is beside a narrower picture fades to black too.
    ctx.globalCompositeOperation = "lighter";
    if (this.from) this.put(this.from, 1 - part);
    this.put(this.shown, part);
    return true;
  }

  private put(picture: HTMLCanvasElement, alpha: number) {
    const r = contain(picture.width, picture.height, this.canvas.width, this.canvas.height);
    this.ctx.globalAlpha = alpha;
    this.ctx.drawImage(picture, r.x, r.y, r.w, r.h);
  }
}
