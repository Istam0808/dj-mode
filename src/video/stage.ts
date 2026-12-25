// The picture: films, CD+G and covers per deck, mixed on the GPU, with
// lyrics and titles over it. Used by the output window and its preview.
import { convertFileSrc } from "@tauri-apps/api/core";
import { api } from "../lib/api";
import type { DeckMedia, DeckOverlays, DeckSnapshot, KaraokeState, SlideView, VideoSettings } from "../lib/types";
import { CDG_H, CDG_W, CdgPlayer } from "./cdg";
import { DECKS, deckFeed, deckPosition } from "./feed";
import { lineAt, parseLrc, sungPart, type LrcLine } from "./lrc";
import { filmFailure, mediaStep } from "./media";
import { audioMix, beatPhase, fit, pickSides } from "./mixer";
import { overlaid } from "./overlay";
import { drawSides, OverlayLayer } from "./overlayLayer";
import { closeVideo, keepTime, silentVideo } from "./player";
import { EFFECTS, FRAGMENT, KIND, TRANSITIONS, VERTEX, VISUALS } from "./shader";
import { Slides } from "./slides";

const COLORS: [number, number, number][] = [
  [0x35, 0xc8, 0xff],
  [0xff, 0x9f, 0x2e],
  [0x4e, 0xe6, 0xb0],
  [0xff, 0x6f, 0xa8],
].map((c) => c.map((v) => v / 255) as [number, number, number]);
/** How many waiting singers the screen lists. */
const SINGERS = 5;
/** How long a title stays up. */
const TITLE_MS = 6000;

type Holds = "none" | "video" | "cdg" | "cover";

interface Source {
  media: DeckMedia;
  video: HTMLVideoElement | null;
  /** The film has a picture and it is ready to draw. */
  videoOk: boolean;
  /** A new frame to upload. */
  fresh: boolean;
  cdg: CdgPlayer | null;
  cdgImage: ImageData | null;
  cover: ImageBitmap | null;
  lyrics: LrcLine[];
  tex: WebGLTexture | null;
  holds: Holds;
  aspect: number;
  level: number;
  gone: boolean;
}

/** How a side shows its picture; `slide`: it is the slides' and no deck's. */
interface Shown {
  kind: number;
  aspect: number;
  slide?: boolean;
}

export interface StageOptions {
  /** A small preview in the main window: no reports, lower resolution. */
  preview?: boolean;
  /** One track by a clock of its own, for the editor of its overlays: no
   * slides, lyrics or titles. `deck`: the one to take the beat and the level
   * from, -1 for none. */
  solo?: { media: DeckMedia; clock(): { at: number; playing: boolean; rate: number }; deck(): number };
  /** A picture of this size whatever the page's, drawn only when `step` is
   * called: for a video recording. */
  record?: { width: number; height: number };
}

/** A deck's state for the editor while no deck holds the track. */
const NO_DECK = { outGain: 1, duration: 0, bpm: null, firstBeat: 0, peak: [0, 0] } as unknown as DeckSnapshot;

export class Stage {
  /** The editor's overlays (with `solo`): it sets them and asks where they are. */
  readonly soloLayer: OverlayLayer | null = null;
  private gl: WebGL2RenderingContext | null = null;
  private prog: WebGLProgram | null = null;
  private loc: Record<string, WebGLUniformLocation | null> = {};
  private black: WebGLTexture | null = null;
  private sources: (Source | null)[] = Array.from({ length: DECKS }, () => null);
  private settings: VideoSettings | null = null;
  private manual = 0;
  private sides: [number, number] = [0, 1];
  private mix = 0;
  private frame = 0;
  private last = performance.now();
  private started = performance.now();
  /** Under all the words of the program. */
  private layersEl: HTMLDivElement;
  /** Each deck's overlays, for those that have any. */
  private layers: (OverlayLayer | null)[] = Array.from({ length: DECKS }, () => null);
  private overlays: DeckOverlays[] = [];
  private lyricsEl: HTMLDivElement;
  private nowEl: HTMLDivElement;
  private nextEl: HTMLDivElement;
  private titleEl: HTMLDivElement;
  private singersEl: HTMLDivElement;
  private messageEl: HTMLDivElement;
  private karaoke: KaraokeState | null = null;
  private slides: Slides;
  private slideTex: WebGLTexture | null = null;
  /** The slides are shown over films too. */
  private slidesOver = false;
  private singersKey = "";
  private shownLine = "";
  private titleKey = "";
  private titleUntil = 0;
  private resize: ResizeObserver;
  /** Something about the picture to tell (the window shows it, the log gets it). */
  onNote: (text: string) => void = () => {};

  constructor(
    private canvas: HTMLCanvasElement,
    private overlay: HTMLElement,
    private opts: StageOptions = {},
  ) {
    this.layersEl = div(overlay, "vo-layers");
    this.lyricsEl = div(overlay, "vo-lyrics");
    this.nowEl = div(this.lyricsEl, "vo-now");
    this.nextEl = div(this.lyricsEl, "vo-next");
    this.titleEl = div(overlay, "vo-title");
    this.singersEl = div(overlay, "vo-singers");
    this.messageEl = div(overlay, "vo-message");
    this.slides = new Slides({
      most: opts.preview ? 640 : 1920,
      url: (path) => convertFileSrc(path),
      onBad: (name) => this.note(`слайд не открылся: ${name}`),
    });
    canvas.addEventListener("webglcontextlost", this.lost);
    canvas.addEventListener("webglcontextrestored", this.restored);
    this.resize = new ResizeObserver(() => this.fitCanvas());
    this.resize.observe(canvas);
    this.initGl();
    if (opts.solo) {
      this.sources[0] = this.open(0, opts.solo.media);
      this.soloLayer = this.layer();
    }
    this.fitCanvas();
    if (!opts.record) this.frame = requestAnimationFrame(this.draw);
  }

  destroy() {
    cancelAnimationFrame(this.frame);
    this.resize.disconnect();
    this.canvas.removeEventListener("webglcontextlost", this.lost);
    this.canvas.removeEventListener("webglcontextrestored", this.restored);
    this.sources.forEach((s, i) => s && this.drop(i));
    this.slides.set(null);
    if (this.slideTex) this.gl?.deleteTexture(this.slideTex);
    this.slideTex = null;
    for (const l of [...this.layers, this.soloLayer]) l?.destroy();
    this.overlay.replaceChildren();
    // Free the GPU at once if the canvas has gone (React may put the same
    // canvas back, with this context, for the next stage).
    const gl = this.gl;
    const canvas = this.canvas;
    setTimeout(() => {
      if (!canvas.isConnected) gl?.getExtension("WEBGL_lose_context")?.loseContext();
    }, 0);
  }

  setSettings(s: VideoSettings) {
    this.settings = s;
  }

  setManual(x: number) {
    this.manual = x;
  }

  setKaraoke(k: KaraokeState | null) {
    this.karaoke = k;
  }

  setSlide(v: SlideView | null) {
    if (this.opts.solo) return;
    this.slidesOver = !!v?.on;
    this.slides.set(v);
  }

  /** Words from the event scheduler, or none. */
  setMessage(text: string | null) {
    if (text) this.messageEl.textContent = text;
    this.messageEl.classList.toggle("on", !!text);
  }

  setMedia(media: (DeckMedia | null)[]) {
    if (this.opts.solo) return;
    for (let i = 0; i < DECKS; i++) {
      const m = media[i] ?? null;
      const s = this.sources[i];
      if (s && m && this.update(i, s, m)) continue;
      if (s) this.drop(i);
      if (m) this.sources[i] = this.open(i, m);
    }
  }

  /** What lies over each deck's picture. It is shown while the deck shows
   * the track it is for: the two are told of one after the other. */
  setOverlays(list: DeckOverlays[]) {
    if (this.opts.solo) return;
    for (let i = 0; i < DECKS; i++) {
      const was = this.overlays[i];
      const now = list[i];
      if (now === was) continue;
      this.overlays[i] = now;
      if (!now?.overlays.length) {
        this.layers[i]?.destroy();
        this.layers[i] = null;
        continue;
      }
      // (Nothing of another track's goes on.)
      if (was?.trackId !== now.trackId) this.layers[i]?.set([]);
      const layer = (this.layers[i] ??= this.layer());
      layer.set(now.overlays);
      // The track was loaded, or saved in the editor: a file that did not open
      // may be there by now.
      layer.retry();
    }
  }

  private layer(): OverlayLayer {
    const l = new OverlayLayer(this.layersEl, {
      url: (path) => convertFileSrc(path),
      // The editor shows it itself; there is nothing to report.
      onBad: (text) => (this.opts.solo ? this.onNote(text) : this.note(text)),
      // (There a file is looked for by hand, and is lost until then.)
      tireless: !this.opts.solo,
    });
    l.fit(...this.screen());
    return l;
  }

  // ------------------------------------------------------------ sources --

  /** News of the track shown already (its lyrics were edited or censored,
   *  someone sings it now): take them up, the film plays on. */
  private update(deck: number, s: Source, media: DeckMedia): boolean {
    const step = mediaStep(s.media, media);
    if (step.kind === "open") return false;
    s.media = media;
    if (step.lyrics) s.lyrics = media.lyrics ? parseLrc(media.lyrics) : [];
    if (step.cover) {
      s.cover?.close();
      s.cover = null;
      if (s.holds === "cover") s.holds = "none";
      if (media.cover) this.loadCover(deck, s);
    }
    if (step.title && this.titleKey === titleKey(deck, media)) {
      // A new singer: the title comes up again; else only its words change.
      if (step.singer) this.titleKey = "";
      else this.fillTitle(media);
    }
    return true;
  }

  private open(deck: number, media: DeckMedia): Source {
    const s: Source = {
      media,
      video: null,
      videoOk: false,
      fresh: false,
      cdg: null,
      cdgImage: null,
      cover: null,
      lyrics: media.lyrics ? parseLrc(media.lyrics) : [],
      tex: this.gl?.createTexture() ?? null,
      holds: "none",
      aspect: 16 / 9,
      level: 0,
      gone: false,
    };
    const name = nameOf(media);
    if (media.video) {
      const v = silentVideo();
      v.addEventListener("loadeddata", () => {
        if (s.gone) return;
        if (v.videoWidth > 0) {
          s.videoOk = true;
          s.fresh = true;
          s.aspect = v.videoWidth / v.videoHeight;
          this.note(`деке ${"ABCD"[deck]}: видео ${v.videoWidth}×${v.videoHeight}, ${v.duration.toFixed(1)} с — ${name}`);
        } else {
          this.note(`деке ${"ABCD"[deck]}: в файле нет картинки, только звук — ${name}`);
        }
      });
      v.addEventListener("seeked", () => (s.fresh = true));
      v.addEventListener("error", () => {
        if (s.gone) return;
        s.videoOk = false;
        this.note(filmFailure(deck, media.path, name, v.error?.code, navigator.userAgent.includes("Mac")));
      });
      const frames = (v as HTMLVideoElement & { requestVideoFrameCallback?: (cb: () => void) => number }).requestVideoFrameCallback;
      if (frames) {
        const each = () => {
          if (s.gone) return;
          s.fresh = true;
          frames.call(v, each);
        };
        frames.call(v, each);
      }
      v.src = convertFileSrc(media.path);
      s.video = v;
    }
    if (media.cdg) {
      api
        .deckCdg(deck, media.trackId)
        .then((b) => {
          if (s.gone) return;
          s.cdg = new CdgPlayer(new Uint8Array(b));
          s.cdgImage = new ImageData(CDG_W, CDG_H);
          this.note(`деке ${"ABCD"[deck]}: CD+G, ${Math.round(s.cdg.packets / 300)} с — ${name}`);
        })
        .catch((e) => this.note(`деке ${"ABCD"[deck]}: CD+G не прочитался (${e}) — ${name}`));
    }
    if (media.cover) this.loadCover(deck, s);
    return s;
  }

  private loadCover(deck: number, s: Source) {
    const { media } = s;
    api
      .deckCover(deck, media.trackId)
      .then((b) => createImageBitmap(new Blob([b])))
      .then((img) => {
        // (Taken away meanwhile, or asked for twice.)
        if (s.gone || !s.media.cover || s.cover) img.close();
        else s.cover = img;
      })
      .catch((e) => this.note(`деке ${"ABCD"[deck]}: обложка не открылась (${e}) — ${nameOf(media)}`));
  }

  private drop(deck: number) {
    const s = this.sources[deck];
    if (!s) return;
    s.gone = true;
    if (s.video) closeVideo(s.video);
    s.cover?.close();
    if (s.tex) this.gl?.deleteTexture(s.tex);
    this.sources[deck] = null;
  }

  private note(text: string) {
    if (this.opts.preview || this.opts.solo) return;
    api.videoLog(text);
    this.onNote(text);
  }

  // ---------------------------------------------------------------- GL --

  private lost = (e: Event) => {
    e.preventDefault();
    this.gl = null;
  };

  private restored = () => {
    this.slideTex = null;
    this.initGl();
    for (const s of this.sources) {
      if (!s) continue;
      s.tex = this.gl?.createTexture() ?? null;
      s.holds = "none";
    }
  };

  private initGl() {
    const gl = this.canvas.getContext("webgl2", { alpha: false, antialias: false, powerPreference: "high-performance", preserveDrawingBuffer: false });
    if (!gl) {
      this.note("WebGL 2 недоступен: картинку не нарисовать");
      return;
    }
    const shader = (type: number, src: string) => {
      const sh = gl.createShader(type)!;
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(sh) ?? "shader");
      return sh;
    };
    const prog = gl.createProgram()!;
    try {
      gl.attachShader(prog, shader(gl.VERTEX_SHADER, VERTEX));
      gl.attachShader(prog, shader(gl.FRAGMENT_SHADER, FRAGMENT));
      gl.linkProgram(prog);
      if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(prog) ?? "link");
    } catch (e) {
      this.note(`шейдер не собрался: ${e}`);
      return;
    }
    gl.useProgram(prog);
    for (const n of ["u_res", "u_time", "u_mix", "u_beat", "u_beatOn", "u_transition", "u_fx", "u_visual", "u_tex0", "u_tex1", "u_kind", "u_fit0", "u_fit1", "u_col0", "u_col1", "u_level", "u_phase"]) {
      this.loc[n] = gl.getUniformLocation(prog, n);
    }
    gl.uniform1i(this.loc.u_tex0, 0);
    gl.uniform1i(this.loc.u_tex1, 1);
    gl.bindVertexArray(gl.createVertexArray());
    this.black = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.black);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([0, 0, 0, 255]));
    this.gl = gl;
    this.prog = prog;
  }

  /** The size of what the overlays lie on, px of the page. */
  private screen(): [number, number] {
    const { record } = this.opts;
    return record ? [record.width, record.height] : [this.canvas.clientWidth, this.canvas.clientHeight];
  }

  private fitCanvas() {
    for (const l of [...this.layers, this.soloLayer]) l?.fit(...this.screen());
    if (this.opts.record) {
      this.canvas.width = this.opts.record.width;
      this.canvas.height = this.opts.record.height;
      this.overlay.style.fontSize = `${this.opts.record.height / 20}px`;
      return;
    }
    const dpr = window.devicePixelRatio || 1;
    const w = this.canvas.clientWidth;
    const h = this.canvas.clientHeight;
    // No more pixels than a 1440p screen, nor than the preview needs.
    const most = this.opts.preview ? 640 : 2560;
    const k = Math.min(dpr, most / Math.max(1, w));
    this.canvas.width = Math.max(2, Math.round(w * k));
    this.canvas.height = Math.max(2, Math.round(h * k));
    this.overlay.style.fontSize = `${Math.max(8, h / 20)}px`;
  }

  /** Put a deck's current picture into its texture; how to show it. From the
   * top: CD+G (karaoke must go on), slides shown over films, the film, and
   * what there is for a track without one. */
  private picture(deck: number, s: Source | null, sideGain: number): Shown {
    const set = this.settings;
    const gl = this.gl;
    const slide: Shown = { kind: KIND.picture, aspect: this.canvas.width / this.canvas.height, slide: true };
    const fallback = (): Shown => {
      // With nothing on the decks too: slides are for before the music as well.
      if (set?.source === "slides" && !this.opts.solo) return this.slideTex && this.slides.ready ? slide : { kind: KIND.visuals, aspect: 1 };
      if (!s) return { kind: KIND.black, aspect: 1 };
      if (set?.source === "black") return { kind: KIND.black, aspect: 1 };
      if (set?.source === "cover" && s.cover) return this.upload(s, "cover") ? { kind: KIND.cover, aspect: s.cover.width / s.cover.height } : { kind: KIND.visuals, aspect: 1 };
      return { kind: KIND.visuals, aspect: 1 };
    };
    if (!gl) return fallback();
    if (s && set?.lyrics !== false && s.cdg && s.cdgImage) {
      s.cdg.seek(this.at(deck));
      if (s.cdg.dirty || s.holds !== "cdg") {
        s.cdg.draw(s.cdgImage);
        this.upload(s, "cdg");
      }
      return { kind: KIND.picture, aspect: 4 / 3 };
    }
    if (this.slidesOver && this.slideTex && this.slides.ready) return slide;
    if (s?.video && s.videoOk && s.video.readyState >= 2) {
      const frames = "requestVideoFrameCallback" in s.video;
      if (s.fresh || s.holds !== "video" || (!frames && !s.video.paused && sideGain > 0)) this.upload(s, "video");
      return { kind: KIND.picture, aspect: s.aspect };
    }
    return fallback();
  }

  /** The slide of this moment into its texture, if it is to be seen at all. */
  private uploadSlide(now: number) {
    const gl = this.gl;
    const set = this.settings;
    if (!gl || !set || !(this.slidesOver || set.source === "slides") || !this.slides.ready) return;
    const fresh = this.slides.draw(now, set.slides.fade, this.canvas.width, this.canvas.height);
    if (this.slideTex && !fresh) return;
    this.slideTex ??= gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.slideTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, this.slides.canvas);
  }

  private upload(s: Source, what: Holds): boolean {
    const gl = this.gl;
    if (!gl || !s.tex) return false;
    if (what === "cover" && s.holds === "cover") return true;
    gl.bindTexture(gl.TEXTURE_2D, s.tex);
    const filter = what === "cdg" ? gl.NEAREST : gl.LINEAR;
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    try {
      if (what === "video" && s.video) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, s.video);
      else if (what === "cdg" && s.cdgImage) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, s.cdgImage);
      else if (what === "cover" && s.cover) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, s.cover);
      else return false;
    } catch (e) {
      // A picture the page may not read (another origin without CORS).
      if (what === "video") s.videoOk = false;
      this.note(`картинку не передать на видеокарту: ${e}`);
      return false;
    }
    s.holds = what;
    s.fresh = false;
    return true;
  }

  // -------------------------------------------------------------- frame --

  private draw = (now: number) => {
    this.frame = requestAnimationFrame(this.draw);
    this.step(now);
  };

  /** Where a deck's track is, seconds; the editor's own clock in its stage. */
  private at(deck: number, now?: number): number {
    const { solo } = this.opts;
    return solo ? solo.clock().at : deckPosition(deck, now);
  }

  /** The decks to show; in the editor its one track, as if on deck A. */
  private decks(): DeckSnapshot[] {
    const { solo } = this.opts;
    const decks = deckFeed.status?.decks ?? [];
    if (!solo) return decks;
    const { at, playing, rate } = solo.clock();
    return [{ ...(decks[solo.deck()] ?? NO_DECK), loaded: true, position: at, playing, rate }];
  }

  /** One frame. By itself on every one of the screen's, or as `record` asks. */
  step(now: number) {
    const dt = Math.min(0.1, (now - this.last) / 1000);
    this.last = now;
    const decks = this.decks();
    const set = this.settings;

    // Which deck each side shows, and the mix.
    this.sides = this.opts.solo ? [0, 0] : pickSides(decks, this.sides);
    const [l, r] = this.sides;
    const target = this.opts.solo ? 0 : set?.mix === "manual" ? this.manual : audioMix(decks, l, r, this.mix);
    this.mix += (target - this.mix) * (1 - Math.exp(-dt / 0.06));
    if (Math.abs(target - this.mix) < 0.002) this.mix = target;

    // Films in step with their decks; only the two on show keep running.
    for (let i = 0; i < DECKS; i++) {
      const s = this.sources[i];
      if (!s?.video || !s.videoOk) continue;
      const d = decks[i];
      const v = s.video;
      if (i !== l && i !== r) {
        if (!v.paused) v.pause();
        continue;
      }
      if (d) keepTime(v, this.at(i, now), d.playing, d.rate, v.duration || d.duration);
    }
    for (let i = 0; i < DECKS; i++) {
      const s = this.sources[i];
      if (!s) continue;
      const p = decks[i]?.peak ?? [0, 0];
      s.level = Math.max(Math.max(p[0], p[1]), s.level * Math.exp(-dt / 0.25));
    }

    const lead = this.mix < 0.5 ? l : r;
    this.drawGl(now, decks, lead);
    this.drawOverlays(now, decks);
    if (!this.opts.solo) this.drawText(now, lead);
  }

  /** The overlays of the two decks on show. */
  private drawOverlays(now: number, decks: DeckSnapshot[]) {
    if (this.soloLayer) {
      this.soloLayer.draw(this.at(0, now), decks[0].playing, decks[0].rate, 1);
      return;
    }
    if (this.layers.every((l) => !l)) return;
    const same = (i: number) => {
      const id = this.overlays[i]?.trackId;
      return !!this.layers[i] && decks[i]?.trackId === id && this.sources[i]?.media.trackId === id;
    };
    const drawn = this.settings?.overlays === false ? [] : overlaid(this.sides, this.mix, same);
    // Those that are over give their clips back first.
    this.layers.forEach((l, i) => drawn.some((s) => s.deck === i) || l?.rest());
    drawSides(drawn.map(({ deck, gain }) => ({ layer: this.layers[deck]!, gain, t: this.at(deck, now), playing: decks[deck].playing, rate: decks[deck].rate })));
  }

  private drawGl(now: number, decks: DeckSnapshot[], lead: number) {
    const gl = this.gl;
    if (!gl || !this.prog) return;
    const set = this.settings;
    const [l, r] = this.sides;
    const w = this.canvas.width;
    const h = this.canvas.height;
    gl.viewport(0, 0, w, h);
    const screen = w / h;
    this.uploadSlide(now);
    const a = this.picture(l, this.sources[l], 1 - this.mix);
    const b = this.picture(r, this.sources[r], this.mix);
    const tex = (i: number, p: Shown) => (p.slide ? this.slideTex : p.kind === KIND.picture || p.kind === KIND.cover ? (this.sources[i]?.tex ?? this.black) : this.black);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, tex(l, a));
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, tex(r, b));
    const phase = (i: number) => beatPhase(decks[i], this.at(i, now));
    const leadPhase = phase(lead);
    let fx = 0;
    for (const f of set?.fx ?? []) {
      const k = EFFECTS.indexOf(f);
      if (k >= 0) fx |= 1 << k;
    }
    const u = this.loc;
    gl.uniform2f(u.u_res, w, h);
    gl.uniform1f(u.u_time, (now - this.started) / 1000);
    // The same slide on both sides: a wipe or a zoom of it would be seen.
    gl.uniform1f(u.u_mix, a.slide && b.slide ? 0 : this.mix);
    gl.uniform1f(u.u_beat, leadPhase ?? 0);
    gl.uniform1f(u.u_beatOn, leadPhase !== null && decks[lead]?.playing ? 1 : 0);
    gl.uniform1i(u.u_transition, Math.max(0, TRANSITIONS.indexOf(set?.transition ?? "fade")));
    gl.uniform1i(u.u_fx, fx);
    gl.uniform1i(u.u_visual, Math.max(0, VISUALS.indexOf(set?.visual ?? "rings")));
    gl.uniform2i(u.u_kind, a.kind, b.kind);
    gl.uniform2f(u.u_fit0, ...fit(a.aspect, screen));
    gl.uniform2f(u.u_fit1, ...fit(b.aspect, screen));
    gl.uniform3f(u.u_col0, ...COLORS[l]);
    gl.uniform3f(u.u_col1, ...COLORS[r]);
    gl.uniform2f(u.u_level, this.sources[l]?.level ?? 0, this.sources[r]?.level ?? 0);
    const still = (now - this.started) / 2000;
    gl.uniform2f(u.u_phase, phase(l) ?? still % 1, phase(r) ?? still % 1);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  /** Lyrics of the deck on show, and its title when it takes over. */
  private drawText(now: number, lead: number) {
    const set = this.settings;
    const s = this.sources[lead];
    const d = deckFeed.status?.decks[lead];
    const time = this.at(lead, now);
    let line = "";
    let next = "";
    let part = 0;
    const showLyrics = set?.lyrics !== false && s && s.lyrics.length > 0 && !(s.cdg && s.cdgImage) && d?.loaded;
    if (showLyrics) {
      const k = lineAt(s.lyrics, time + 0.15);
      const cur = s.lyrics[k];
      // A line stays up while it is sung, and a little after.
      if (cur && time < cur.end + 1) {
        line = cur.text;
        part = sungPart(cur, time);
      }
      next = s.lyrics[k + 1]?.text ?? "";
      if (!line && next && s.lyrics[k + 1].t - time > 6) next = "";
    }
    const key = `${line}\u0000${next}`;
    if (key !== this.shownLine) {
      this.shownLine = key;
      this.nowEl.textContent = line;
      this.nextEl.textContent = next;
      this.lyricsEl.classList.toggle("on", !!(line || next));
    }
    this.nowEl.style.setProperty("--sung", `${(part * 100).toFixed(1)}%`);

    if (set?.titles !== false && s && d?.playing && d.outGain > 0.05) {
      const k = titleKey(lead, s.media);
      if (k !== this.titleKey) {
        this.titleKey = k;
        this.fillTitle(s.media);
        this.titleUntil = now + TITLE_MS;
      }
    }
    this.titleEl.classList.toggle("on", set?.titles !== false && now < this.titleUntil);
    this.drawSingers();
  }

  private fillTitle(m: DeckMedia) {
    this.titleEl.replaceChildren();
    if (m.singer) div(this.titleEl, "vo-singer").textContent = `Поёт: ${m.singer}`;
    if (m.artist) div(this.titleEl, "vo-artist").textContent = m.artist;
    div(this.titleEl, "vo-name").textContent = nameOf(m);
  }

  /** Between songs, who sings next (the karaoke queue). */
  private drawSingers() {
    const k = this.karaoke;
    const show = this.settings?.singers !== false && !!k && !k.now && k.queue.length > 0;
    if (show) {
      const list = k.queue.slice(0, SINGERS);
      const key = JSON.stringify([k.queue.length, list.map((e) => [e.singer, e.title, e.artist])]);
      if (key !== this.singersKey) {
        this.singersKey = key;
        this.singersEl.replaceChildren();
        div(this.singersEl, "vo-singers-head").textContent = "Следующие певцы";
        list.forEach((e, i) => {
          const row = div(this.singersEl, `vo-singer-row ${i === 0 ? "first" : ""}`);
          div(row, "vo-singer-name").textContent = `${i + 1}. ${e.singer || "Без имени"}`;
          div(row, "vo-singer-song").textContent = e.artist ? `${e.title} — ${e.artist}` : e.title;
        });
        const more = k.queue.length - list.length;
        if (more > 0) div(this.singersEl, "vo-singers-more").textContent = `и ещё ${more}`;
      }
    }
    this.singersEl.classList.toggle("on", show);
  }
}

/** What to call a track: its title, or its file. */
function nameOf(m: DeckMedia): string {
  return m.title || m.path.split(/[\\/]/).pop() || "";
}

/** Whose title was shown last. */
function titleKey(deck: number, m: DeckMedia): string {
  return `${deck}:${m.trackId}`;
}

function div(parent: HTMLElement, cls: string): HTMLDivElement {
  const e = document.createElement("div");
  e.className = cls;
  parent.appendChild(e);
  return e;
}
