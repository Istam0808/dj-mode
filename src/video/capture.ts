// One recording of the picture as the window does it: draws 30 frames a
// second, has the system's encoder compress them (WebCodecs, H.264) and hands
// them to the app in order, with the time each was drawn at by the app's
// clock. No Tauri here: tested with node and a made-up encoder.
import type { VideoCapture } from "../lib/types.ts";
import { clockOffset, codecs, pack, Pacer, type Packet } from "./avframes.ts";

/** A frame that can be begun from comes this often, ms: by time, for frames
 * may be left out. */
const KEY_EVERY = 2000;
/** With so many frames in the encoder, or on their way to the app, the next
 * one is left out: they must not pile up. */
const ENCODING = 8;
const SENDING = 60;
/** So long the first frame waits for what is on show to open, ms: players and
 * sites show it as the face of the film. No longer: the app gives up on a
 * picture that does not come. */
const OPENING = 1500;

/** What draws the picture (a Stage in its record mode). */
export interface Scene {
  step(now: number): void;
  /** Nothing the last `step` should have shown was still being opened. */
  ready(): boolean;
  paint(x: CanvasRenderingContext2D, now: number): void;
  destroy(): void;
}

export interface CaptureIo {
  /** The app's clock, ms. */
  clock(): Promise<number>;
  push(session: number, packets: Uint8Array): Promise<unknown>;
  /** It cannot go on: what to tell the user. */
  fail(message: string): void;
  /** It goes on, but the app did not take some pictures, and why. */
  lost(message: string): void;
  scene(width: number, height: number): Scene;
}

/** What the system's encoder is asked for; null: it has no H.264. */
export async function encoderConfig({ width, height, fps, kbps }: Omit<VideoCapture, "session">): Promise<VideoEncoderConfig | null> {
  if (typeof VideoEncoder === "undefined" || typeof VideoFrame === "undefined") return null;
  for (const codec of codecs(height)) {
    const config: VideoEncoderConfig = {
      codec,
      width,
      height,
      bitrate: kbps * 1000,
      bitrateMode: "constant",
      framerate: fps,
      latencyMode: "realtime",
      avc: { format: "avc" },
    };
    const known = await VideoEncoder.isConfigSupported(config).catch(() => null);
    if (known?.supported) return config;
  }
  return null;
}

/** Why the picture cannot be recorded here. */
export const noEncoder = (mac: boolean): string =>
  mac ? "Запись видео работает на macOS 13.3 и новее" : "Эта система не умеет сжимать видео в H.264. Обновите Microsoft Edge WebView2";

const bytesOf = (b: AllowSharedBufferSource) => (ArrayBuffer.isView(b) ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : new Uint8Array(b)).slice();
const same = (a: Uint8Array | null, b: Uint8Array) => a?.length === b.length && b.every((v, i) => v === a[i]);

export class Capture {
  readonly session: number;
  private plan: VideoCapture;
  private io: CaptureIo;
  private mac: boolean;
  private canvas: HTMLCanvasElement | null = null;
  private x: CanvasRenderingContext2D | null = null;
  private scene: Scene | null = null;
  private encoder: VideoEncoder | null = null;
  private pacer: Pacer;
  /** Added to this window's clock it gives the app's. */
  private offset = 0;
  private at = -Infinity;
  private keyAt = -Infinity;
  /** Since when the first frame has been waited for. */
  private since: number | null = null;
  /** How to read the pictures (avcC), and whether the app was told. */
  private config: Uint8Array | null = null;
  private told = false;
  private queue: Packet[] = [];
  private pumping: Promise<void> | null = null;
  /** Some were lost on the way: nothing is of use before the next key frame. */
  private broken = false;
  /** The last batch did not get through: it was told of. */
  private stuck = false;
  private over = false;

  constructor(plan: VideoCapture, io: CaptureIo, mac = navigator.userAgent.includes("Mac")) {
    this.plan = plan;
    this.session = plan.session;
    this.io = io;
    this.mac = mac;
    this.pacer = new Pacer(plan.fps);
  }

  async start(): Promise<void> {
    try {
      const { width, height } = this.plan;
      const config = await encoderConfig(this.plan);
      if (!config) return this.fail(noEncoder(this.mac));
      const pings = [];
      for (let i = 0; i < 5; i++) {
        const sent = performance.now();
        const server = await this.io.clock();
        pings.push({ sent, got: performance.now(), server });
      }
      if (this.over) return;
      this.offset = clockOffset(pings);
      this.scene = this.io.scene(width, height);
      this.canvas = document.createElement("canvas");
      this.canvas.width = width;
      this.canvas.height = height;
      this.x = this.canvas.getContext("2d", { alpha: false });
      const encoder = new VideoEncoder({ output: this.output, error: (e) => this.fail(`Запись видео остановлена: кодер системы не справился (${e.message})`) });
      encoder.configure(config);
      this.encoder = encoder;
    } catch (e) {
      this.fail(`Запись видео не началась: ${e instanceof Error ? e.message : e}`);
    }
  }

  /** The screen is about to show a frame, or a timer says so: whoever comes
   * first draws it. */
  tick = (now: number) => {
    const { encoder, scene, canvas, x } = this;
    if (this.over || !encoder || !scene || !canvas || !x || !this.pacer.due(now)) return;
    if (encoder.encodeQueueSize > ENCODING || this.queue.length > SENDING) return;
    const at = now + this.offset;
    // (The two clocks of the screen and the timer differ by a hair.)
    if (at < this.at + 1) return;
    try {
      scene.step(now);
      this.since ??= now;
      if (this.at === -Infinity && now - this.since < OPENING && !scene.ready()) return;
      scene.paint(x, now);
      const keyFrame = at - this.keyAt >= KEY_EVERY;
      const frame = new VideoFrame(canvas, { timestamp: Math.round(at * 1000) });
      try {
        encoder.encode(frame, { keyFrame });
      } finally {
        frame.close();
      }
      this.at = at;
      if (keyFrame) this.keyAt = at;
    } catch (e) {
      this.fail(`Запись видео остановлена: ${e instanceof Error ? e.message : e}`);
    }
  };

  /** The rest is compressed and sent; then everything is given back. */
  async stop(): Promise<void> {
    if (this.over) return;
    this.over = true;
    try {
      if (this.encoder?.state === "configured") await this.encoder.flush();
      await this.pumping;
    } catch {
      /* the app has ended the session already */
    }
    this.free();
  }

  private fail(message: string) {
    if (this.over) return;
    this.over = true;
    this.free();
    this.io.fail(message);
  }

  private free() {
    if (this.encoder && this.encoder.state !== "closed") this.encoder.close();
    this.encoder = null;
    this.scene?.destroy();
    this.scene = null;
    // (Its memory goes at once, not when it is swept up.)
    if (this.canvas) this.canvas.width = this.canvas.height = 0;
    this.canvas = this.x = null;
    this.queue = [];
  }

  private output = (chunk: EncodedVideoChunk, meta?: EncodedVideoChunkMetadata) => {
    const at = chunk.timestamp / 1000;
    const key = chunk.type === "key";
    if (this.broken && !key) return;
    this.broken = false;
    // It comes with the first picture; some encoders say it again with every
    // key frame, others never: it is kept for when the app has to hear it again.
    const about = meta?.decoderConfig?.description;
    if (about) {
      const data = bytesOf(about);
      if (!same(this.config, data)) this.told = false;
      this.config = data;
    }
    if (!this.told && this.config) {
      this.queue.push({ at, key: false, config: true, data: this.config });
      this.told = true;
    }
    const data = new Uint8Array(chunk.byteLength);
    chunk.copyTo(data);
    this.queue.push({ at, key, config: false, data });
    this.pumping ??= this.pump().finally(() => (this.pumping = null));
  };

  /** One batch after another: the order holds. */
  private async pump() {
    while (this.queue.length) {
      const batch = this.queue;
      this.queue = [];
      try {
        await this.io.push(this.session, pack(batch));
        this.stuck = false;
      } catch (e) {
        if (!this.stuck && !this.over) this.io.lost(e instanceof Error ? e.message : String(e));
        this.stuck = true;
        // Go on from a new key frame, with how to read it.
        this.queue = [];
        this.broken = true;
        this.told = false;
        this.keyAt = -Infinity;
      }
    }
  }
}
