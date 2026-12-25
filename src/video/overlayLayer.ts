// The overlays of one track on the screen: a 16:9 frame over the picture with
// an element for each text, picture and clip. What is seen when is worked out
// in overlay.ts; here it is put on the page, or painted onto a canvas for a
// recording. No Tauri here: tested with node.
import { CLIPS, clipsFor, clipsWanted, clipTime, frameBox, letters, look, type ClipOverlay, type Look, type Overlay, type TextOverlay } from "./overlay.ts";
import { closeVideo, keepTime, silentVideo } from "./player.ts";

/** Fonts that come with the system; `sans` is the window's own. */
const FONTS: Record<TextOverlay["font"], { family: string; weight: number }> = {
  sans: { family: "inherit", weight: 700 },
  serif: { family: 'Georgia, "Times New Roman", serif', weight: 700 },
  display: { family: 'Impact, "Arial Black", sans-serif', weight: 400 },
  mono: { family: "Menlo, Consolas, monospace", weight: 700 },
};
/** A line's height and the outline, in sizes of the letters. */
const LINE = 1.2;
const OUTLINE = 0.05;
/** The outline is the text itself drawn round about: both engines agree on it.
 * (With eight of them the corners of large letters are seen to be steps.) */
const ROUND = Array.from({ length: 16 }, (_, k): [number, number] => [Math.cos((k * Math.PI) / 8) * OUTLINE, Math.sin((k * Math.PI) / 8) * OUTLINE]);
/** A picture is made ready when the track is this near, seconds. */
const NEAR = 5;
/** A file that did not open is asked for again after this long, ms: its disk
 * may have been plugged in. */
const AGAIN = 10000;

const nameOf = (path: string) => path.split(/[\\/]/).pop() || path;
/** What an element can be used for again: any text, or the same file. */
const keyOf = (o: Overlay) => (o.kind === "text" ? "text" : `${o.kind}:${o.path}`);
const canvasOf = (w: number, h: number) => {
  const c = document.createElement("canvas");
  c.width = Math.max(1, Math.ceil(w));
  c.height = Math.max(1, Math.ceil(h));
  return c;
};

interface Item {
  o: Overlay;
  /** Null for a clip that is not open. */
  el: HTMLElement | null;
  /** A text's letters: those there already, and the room for the rest. */
  seen: HTMLElement | null;
  rest: HTMLElement | null;
  image: HTMLImageElement | null;
  video: HTMLVideoElement | null;
  /** Asked to be made ready. */
  asked: boolean;
  /** There is something to show. */
  ready: boolean;
  /** It does not open, and since when (ms). */
  bad: boolean;
  badAt: number;
  /** How it is now; null: not on the screen. */
  look: Look | null;
  /** What was written to the page last. */
  was: Written;
  /** For `paint`: the text drawn, or the clip's last picture. */
  kept: HTMLCanvasElement | null;
  keptKey: string;
}

interface Written {
  shown: boolean;
  opacity: number;
  /** Null: nothing yet, not even that it stands by its middle. */
  move: string | null;
  chars: number;
  size: number;
}
const written = (): Written => ({ shown: false, opacity: -1, move: null, chars: -1, size: -1 });

export interface LayerOptions {
  /** An address the page may load the file from. */
  url(path: string): string;
  /** A picture or a clip did not open. */
  onBad(text: string): void;
  /** One that did not open is tried again by itself while it is due. */
  tireless?: boolean;
  /** The window's font, for a layer that is on no page to take it from. */
  font?: string;
}

export class OverlayLayer {
  private box: HTMLDivElement;
  private opts: LayerOptions;
  private items: Item[] = [];
  private list: Overlay[] = [];
  private clips = false;
  private width = 0;
  private height = 0;
  private gain = -1;
  /** Something is on the screen, or open for it. */
  private open = false;
  private sheet: HTMLCanvasElement | null = null;
  /** Told about already: the editor gives its list at every move. */
  private told = new Set<string>();

  constructor(parent: HTMLElement, opts: LayerOptions) {
    this.opts = opts;
    this.box = document.createElement("div");
    this.box.className = "vo-layer";
    this.box.style.display = "none";
    parent.appendChild(this.box);
  }

  /** The size of the screen it lies on. */
  fit(w: number, h: number) {
    const f = frameBox(w, h);
    this.width = f.w;
    this.height = f.h;
    const { style } = this.box;
    style.left = `${f.x}px`;
    style.top = `${f.y}px`;
    style.width = `${f.w}px`;
    style.height = `${f.h}px`;
  }

  /** What there is now. Elements whose text or file is still there stay as
   * they are: a clip plays on while its place is being dragged. */
  set(list: Overlay[]) {
    const old: (Item | null)[] = this.items;
    const take = (i: number, key: string): Item | null => {
      const item = old[i];
      if (!item || keyOf(item.o) !== key) return null;
      old[i] = null;
      return item;
    };
    // First those in the same place of the list, so that of two alike each
    // stays itself.
    const items = list.map((o, i) => take(i, keyOf(o)));
    this.items = list.map((o, i) => {
      let item = items[i];
      for (let k = 0; !item && k < old.length; k++) item = take(k, keyOf(o));
      item ??= this.make(o);
      const was = item.o;
      item.o = o;
      if (item.el) this.dress(item, i, was);
      return item;
    });
    for (const item of old) if (item) this.close(item);
    this.list = list;
    this.clips = list.some((o) => o.kind === "video");
  }

  /** Files that did not open are tried again now: all, or the one at `path`. */
  retry(path?: string) {
    this.items.forEach(({ bad, o }, i) => bad && (path == null || (o.kind !== "text" && o.path === path)) && this.renew(i));
  }

  /** One frame: `t` seconds into the track, which goes at `rate` while
   * `playing`; `gain`: how much of this side is seen, 0…1. At most `most`
   * clips are open; returns how many are. */
  draw(t: number, playing: boolean, rate: number, gain: number, most = CLIPS): number {
    let open = 0;
    if (this.clips) {
      const wanted = clipsWanted(this.list, t, playing && rate < 0, (i) => (this.items[i].bad ? "bad" : this.items[i].video ? "open" : "shut"), most);
      this.items.forEach((item, i) => {
        if (item.o.kind !== "video") return;
        if (!wanted.includes(i)) return this.shut(item);
        open++;
        this.follow(item, item.video ?? this.openClip(item, i, item.o), t, playing, rate);
      });
    }
    if (this.opts.tireless) this.askAgain(t, most - open);
    let any = open > 0;
    for (const item of this.items) {
      item.look = look(item.o, t);
      if (item.image && !item.asked && !item.bad && t >= item.o.start - NEAR && t < item.o.end + NEAR) this.decode(item, item.image);
      if (item.look && item.el) any = true;
      this.write(item);
    }
    if (any !== this.open) {
      this.open = any;
      this.box.style.display = any ? "" : "none";
    }
    if (gain !== this.gain) {
      this.gain = gain;
      this.box.style.opacity = String(gain);
    }
    return open;
  }

  /** A picture or a clip that is due is still being opened. */
  get opening(): boolean {
    return this.items.some((item) => !!item.look && !!item.el && !item.ready && !item.bad);
  }

  /** Nothing of it is on the screen, and nothing is kept open for it. */
  rest() {
    if (!this.open) return;
    this.open = false;
    for (const item of this.items) {
      this.shut(item);
      item.look = null;
    }
    this.box.style.display = "none";
  }

  /** The same picture onto a canvas of `w` × `h` (a video recording has no
   * page to show the elements on): what the last `draw` was about. */
  paint(x: CanvasRenderingContext2D, w: number, h: number): void {
    const gain = Math.max(0, Math.min(1, this.gain));
    const shown = this.items.filter((item) => this.seen(item));
    if (!shown.length || !gain) return;
    const f = frameBox(w, h);
    // Two that lie over each other fade as one, as they do on the page.
    const sheet = gain < 1 && shown.length > 1 ? this.clean(w, h) : null;
    const to = sheet ? sheet.getContext("2d")! : x;
    x.save();
    for (const item of shown) {
      const l = item.look!;
      const p = this.picture(item, f.w, f.h);
      if (!p) continue;
      const [pw, ph] = [p.w * l.scale, p.h * l.scale];
      to.globalAlpha = l.opacity * (sheet ? 1 : gain);
      to.drawImage(p.from, f.x + (item.o.x + l.dx) * f.w - pw / 2, f.y + (item.o.y + l.dy) * f.h - ph / 2, pw, ph);
    }
    if (sheet) {
      x.globalAlpha = gain;
      x.drawImage(sheet, 0, 0);
    }
    x.restore();
  }

  /** Where the `i`th is on the page, while it is on the screen. */
  rect(i: number): DOMRect | null {
    const item = this.items[i];
    return item?.look && item.el && !item.bad ? item.el.getBoundingClientRect() : null;
  }

  destroy(): void {
    this.set([]);
    this.box.remove();
  }

  // -------------------------------------------------------------- items --

  private make(o: Overlay): Item {
    const item: Item = {
      o,
      el: null,
      seen: null,
      rest: null,
      image: null,
      video: null,
      asked: false,
      ready: o.kind === "text",
      bad: false,
      badAt: 0,
      look: null,
      was: written(),
      kept: null,
      keptKey: "",
    };
    if (o.kind === "text") {
      item.el = document.createElement("div");
      item.el.className = "vo-item vo-text";
      item.seen = document.createElement("span");
      item.rest = document.createElement("span");
      // Holds the room, so that the text does not move while it is typed.
      item.rest.style.visibility = "hidden";
      item.el.append(item.seen, item.rest);
    } else if (o.kind === "image") {
      const img = document.createElement("img");
      img.className = "vo-item";
      // (Without this it could not be painted onto a canvas that is read.)
      img.crossOrigin = "anonymous";
      img.addEventListener("error", () => this.broken(item, `вставка: картинка не открылась — ${nameOf(o.path)}`));
      img.src = this.opts.url(o.path);
      item.el = item.image = img;
    }
    if (item.el) this.box.appendChild(item.el);
    return item;
  }

  /** What does not change with time. `was`: what it was made for before. */
  private dress(item: Item, i: number, was: Overlay) {
    const { o } = item;
    const { style } = item.el!;
    style.zIndex = String(i);
    style.left = `${o.x * 100}%`;
    style.top = `${o.y * 100}%`;
    if (o.kind !== "text") {
      style.width = `${o.size * 100}%`;
      return;
    }
    style.lineHeight = String(LINE);
    style.fontFamily = FONTS[o.font].family;
    style.fontWeight = String(FONTS[o.font].weight);
    style.color = o.color;
    style.textShadow = o.outline ? ROUND.map(([x, y]) => `${x.toFixed(3)}em ${y.toFixed(3)}em 0 ${o.outline}`).join(", ") : "none";
    if (was.kind === "text" && was.text !== o.text) item.was.chars = -1;
  }

  private write(item: Item) {
    const { o, el, was } = item;
    if (!el) return;
    const shown = this.seen(item);
    if (shown !== was.shown) {
      was.shown = shown;
      el.style.visibility = shown ? "visible" : "hidden";
    }
    const l = item.look;
    if (!l) return;
    if (l.opacity !== was.opacity) {
      was.opacity = l.opacity;
      el.style.opacity = String(l.opacity);
    }
    const move = l.dx || l.dy || l.scale !== 1 ? ` translate(${(l.dx * this.width).toFixed(1)}px, ${(l.dy * this.height).toFixed(1)}px) scale(${l.scale.toFixed(4)})` : "";
    if (move !== was.move) {
      was.move = move;
      el.style.transform = `translate(-50%, -50%)${move}`;
    }
    if (o.kind !== "text") return;
    const size = o.size * this.height;
    if (size !== was.size) {
      was.size = size;
      el.style.fontSize = `${size}px`;
    }
    if (l.chars !== was.chars) {
      was.chars = l.chars;
      const all = letters(o.text);
      // Text only, whatever is written in it.
      item.seen!.textContent = all.slice(0, l.chars).join("");
      item.rest!.textContent = all.slice(l.chars).join("");
    }
  }

  private seen(item: Item): boolean {
    return !!item.look && !!item.el && item.ready && !item.bad;
  }

  private decode(item: Item, img: HTMLImageElement) {
    item.asked = true;
    // (One that fails to open says so with an event of its own.)
    img.decode().then(
      () => (item.ready = true),
      () => (item.ready = img.naturalWidth > 0),
    );
  }

  /** Those that are due and did not open; `room`: for so many more clips (it
   * must not cost one that is seen its place). */
  private askAgain(t: number, room: number) {
    this.items.forEach(({ bad, badAt, o }, i) => {
      if (!bad || t < o.start - NEAR || t >= o.end || performance.now() - badAt < AGAIN) return;
      if (o.kind === "video" && room-- <= 0) return;
      this.renew(i);
    });
  }

  /** Made anew, as if it had just come. */
  private renew(i: number) {
    const { o } = this.items[i];
    this.close(this.items[i]);
    const item = (this.items[i] = this.make(o));
    if (item.el) this.dress(item, i, o);
  }

  private broken(item: Item, text: string) {
    item.bad = true;
    item.badAt = performance.now();
    if (this.told.has(text) || !this.items.includes(item)) return;
    this.told.add(text);
    this.opts.onBad(text);
  }

  // -------------------------------------------------------------- clips --

  private openClip(item: Item, i: number, o: ClipOverlay): HTMLVideoElement {
    const v = silentVideo();
    v.className = "vo-item";
    v.style.visibility = "hidden";
    v.addEventListener("error", () => {
      if (item.video !== v) return;
      this.broken(item, `вставка: клип не открылся${v.error?.code === 4 ? " (кодек не поддерживается системой)" : ""} — ${nameOf(o.path)}`);
      this.shut(item);
    });
    item.el = item.video = v;
    item.was = written();
    this.dress(item, i, o);
    v.src = this.opts.url(o.path);
    this.box.appendChild(v);
    return v;
  }

  /** In step with the track, as films are. */
  private follow(item: Item, v: HTMLVideoElement, t: number, playing: boolean, rate: number) {
    if (!(v.duration > 0)) return;
    const c = clipTime(item.o, t, v.duration);
    keepTime(v, c.at, playing && c.running, rate * c.rate, v.duration);
    // Not before it is in its place: opened in the middle, it has only its
    // first picture until it has jumped there.
    if (v.readyState >= 2 && !v.seeking) item.ready = true;
  }

  private shut(item: Item) {
    const v = item.video;
    if (!v) return;
    item.el = item.video = item.kept = null;
    item.ready = false;
    closeVideo(v);
    v.remove();
  }

  private close(item: Item) {
    this.shut(item);
    item.look = null;
    item.image?.removeAttribute("src");
    item.el?.remove();
  }

  // ------------------------------------------------------------ painting --

  /** An empty canvas to put a whole side together on. */
  private clean(w: number, h: number): HTMLCanvasElement {
    if (this.sheet?.width !== w || this.sheet.height !== h) this.sheet = canvasOf(w, h);
    else this.sheet.getContext("2d")!.clearRect(0, 0, w, h);
    return this.sheet;
  }

  /** Its picture and the size it has in a frame of `fw` × `fh`. */
  private picture(item: Item, fw: number, fh: number): { from: CanvasImageSource; w: number; h: number } | null {
    const { o, image, video } = item;
    if (o.kind === "text") return this.lettering(item, o, fh);
    const w = o.size * fw;
    if (image) return image.naturalWidth > 0 ? { from: image, w, h: (w * image.naturalHeight) / image.naturalWidth } : null;
    if (!video || !(video.videoWidth > 0)) return null;
    const h = (w * video.videoHeight) / video.videoWidth;
    // While it jumps (round its loop, say) a <video> has nothing to draw: the
    // picture before that stays, as it does on the page.
    if (video.readyState >= 2 && !video.seeking) {
      if (item.kept?.width !== Math.ceil(w) || item.kept.height !== Math.ceil(h)) item.kept = canvasOf(w, h);
      item.kept.getContext("2d")!.drawImage(video, 0, 0, item.kept.width, item.kept.height);
    }
    return item.kept && { from: item.kept, w, h };
  }

  /** The text drawn once and kept while it stays the same: with its outline
   * it is one picture, and fades as one. */
  private lettering(item: Item, o: TextOverlay, fh: number): { from: CanvasImageSource; w: number; h: number } {
    const size = o.size * fh;
    const chars = item.look!.chars;
    const key = JSON.stringify([size, chars, o.text, o.color, o.outline, o.font]);
    if (item.kept && item.keptKey === key) return { from: item.kept, w: item.kept.width, h: item.kept.height };
    const { family, weight } = FONTS[o.font];
    const font = `${weight} ${size}px ${family === "inherit" ? this.opts.font || getComputedStyle(this.box).fontFamily || "sans-serif" : family}`;
    const all = o.text.split("\n");
    const measure = (item.kept ?? canvasOf(1, 1)).getContext("2d")!;
    measure.font = font;
    const widths = all.map((line) => measure.measureText(line).width);
    // Room for the outline and for letters that lean out.
    const pad = size * 0.2;
    const c = canvasOf(Math.max(...widths) + pad * 2, all.length * LINE * size + pad * 2);
    const x = c.getContext("2d")!;
    x.font = font;
    x.textBaseline = "alphabetic";
    const m = x.measureText("x");
    const base = (LINE * size - (m.fontBoundingBoxAscent + m.fontBoundingBoxDescent)) / 2 + m.fontBoundingBoxAscent;
    // As much of each line as has been typed.
    let left = chars;
    const lines = all.map((line) => {
      const part = letters(line).slice(0, Math.max(0, left)).join("");
      left -= letters(line).length + 1;
      return part;
    });
    const put = (color: string, dx: number, dy: number) => {
      x.fillStyle = color;
      lines.forEach((line, i) => line && x.fillText(line, (c.width - widths[i]) / 2 + dx, pad + i * LINE * size + base + dy));
    };
    if (o.outline) for (const [dx, dy] of ROUND) put(o.outline, dx * size, dy * size);
    put(o.color, 0, 0);
    item.kept = c;
    item.keptKey = key;
    return { from: c, w: c.width, h: c.height };
  }
}

/** One frame of the decks on show, the side seen more first (`overlaid`). */
export function drawSides(sides: { layer: OverlayLayer; gain: number; t: number; playing: boolean; rate: number }[]) {
  let open = 0;
  for (const { layer, gain, t, playing, rate } of sides) open += layer.draw(t, playing, rate, gain, clipsFor(gain, open));
}
