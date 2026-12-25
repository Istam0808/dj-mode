// Run with `npm test`. The system's encoder and the canvas are made up.
import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import type { VideoCapture } from "../lib/types.ts";
import { Capture, noEncoder } from "./capture.ts";

interface Sent {
  at: number;
  key: boolean;
  config: boolean;
  data: number[];
}

/** The bytes the app gets, read as it reads them. */
function unpack(b: Uint8Array): Sent[] {
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const out: Sent[] = [];
  for (let at = 0; at < b.length; ) {
    const n = v.getUint32(at, true);
    const flags = v.getUint8(at + 4);
    out.push({ at: v.getFloat64(at + 5, true), key: !!(flags & 1), config: !!(flags & 2), data: [...b.subarray(at + 13, at + 13 + n)] });
    at += 13 + n;
  }
  return out;
}

class Frame {
  timestamp: number;
  closed = false;
  constructor(_from: unknown, { timestamp }: { timestamp: number }) {
    this.timestamp = timestamp;
    frames.push(this);
  }
  close() {
    this.closed = true;
  }
}

class Encoder {
  /** Codecs the system has. */
  static has = ["avc1.4d001f"];
  static isConfigSupported = async (c: { codec: string }) => ({ supported: Encoder.has.includes(c.codec), config: c });
  state = "unconfigured";
  encodeQueueSize = 0;
  config: Record<string, unknown> = {};
  /** What it was given and has not said the pictures of yet. */
  held: { timestamp: number; key: boolean }[] = [];
  hold = false;
  private n = 0;
  private io: { output(chunk: unknown, meta?: unknown): void; error(e: Error): void };
  constructor(io: Encoder["io"]) {
    this.io = io;
    encoders.push(this);
  }
  configure(c: Record<string, unknown>) {
    this.config = c;
    this.state = "configured";
  }
  encode({ timestamp, closed }: Frame, { keyFrame }: { keyFrame: boolean }) {
    assert.equal(closed, false);
    this.held.push({ timestamp, key: keyFrame });
    if (!this.hold) this.give();
  }
  give() {
    for (const { timestamp, key } of this.held.splice(0)) {
      const data = [key ? 101 : 65, this.n++];
      const chunk = { type: key ? "key" : "delta", timestamp, byteLength: 2, copyTo: (to: Uint8Array) => to.set(data) };
      // As in WebKit: how to read them is said once, with the first.
      this.io.output(chunk, this.n === 1 ? { decoderConfig: { description: new Uint8Array([1, 77, 0, 31]) } } : undefined);
    }
  }
  async flush() {
    this.give();
  }
  close() {
    this.state = "closed";
  }
  breakDown() {
    this.io.error(new Error("no more"));
  }
}

let frames: Frame[] = [];
let encoders: Encoder[] = [];
const world = globalThis as unknown as Record<string, unknown>;

beforeEach(() => {
  frames = [];
  encoders = [];
  Encoder.has = ["avc1.4d001f"];
  world.VideoEncoder = Encoder;
  world.VideoFrame = Frame;
  world.document = { createElement: () => ({ width: 0, height: 0, getContext: () => ({}) }) };
});

const settled = () => new Promise((r) => setTimeout(r, 0));
const PLAN: VideoCapture = { session: 3, width: 1280, height: 720, fps: 30, kbps: 4500 };
/** The app's clock is so far ahead of the window's. */
const AHEAD = 70_000;

function capture(plan = PLAN) {
  const log = { sent: [] as Sent[], sessions: new Set<number>(), fails: [] as string[], lost: [] as string[], drawn: [] as string[], ready: true, scenes: 0, gone: 0, refuse: false, inside: 0, most: 0 };
  const c = new Capture(
    plan,
    {
      clock: async () => performance.now() + AHEAD,
      push: async (session, bytes) => {
        log.most = Math.max(log.most, ++log.inside);
        await settled();
        log.inside--;
        if (log.refuse) throw new Error("no");
        log.sessions.add(session);
        log.sent.push(...unpack(bytes));
      },
      fail: (m) => log.fails.push(m),
      lost: (m) => log.lost.push(m),
      scene: () => {
        log.scenes++;
        return { step: () => log.drawn.push("step"), ready: () => log.ready, paint: () => log.drawn.push("paint"), destroy: () => log.gone++ };
      },
    },
    true,
  );
  /** The screen's frames, 60 a second. */
  const show = async (from: number, secs: number) => {
    for (let i = 0; i < secs * 60; i++) {
      c.tick(from + (i * 1000) / 60);
      if (i % 20 === 0) await settled();
    }
    await settled();
    await settled();
  };
  return { c, log, show };
}

test("thirty pictures a second in order, by the app's clock", async () => {
  const { c, log, show } = capture();
  c.tick(1);
  assert.equal(log.scenes, 0, "not started yet");
  await c.start();
  assert.deepEqual([encoders[0].config.codec, encoders[0].config.width, encoders[0].config.bitrate, encoders[0].config.framerate], ["avc1.4d001f", 1280, 4_500_000, 30]);
  assert.deepEqual(encoders[0].config.avc, { format: "avc" });
  await show(1000, 5);
  const [config, ...pictures] = log.sent;
  assert.deepEqual([config.config, config.key, config.data], [true, false, [1, 77, 0, 31]]);
  assert.equal(pictures.filter((p) => p.config).length, 0, "how to read them is said once");
  assert.ok(Math.abs(pictures.length - 150) <= 1, `${pictures.length}`);
  assert.deepEqual(pictures.map((p) => p.data[1]), pictures.map((_, i) => i));
  assert.ok(Math.abs(pictures[0].at - (1000 + AHEAD)) < 5, `${pictures[0].at}`);
  assert.ok(Math.abs(pictures.at(-1)!.at - pictures[0].at - 4967) < 20);
  assert.deepEqual(pictures.filter((p) => p.key).map((p) => Math.round((p.at - pictures[0].at) / 100)), [0, 20, 40]);
  // Drawn and painted in one go, and every frame given back.
  assert.deepEqual(log.drawn.slice(0, 4), ["step", "paint", "step", "paint"]);
  assert.ok(frames.every((f) => f.closed));
  assert.deepEqual([[...log.sessions], log.most, log.fails], [[3], 1, []]);
  await c.stop();
});

test("the first picture waits until what is on show is open", async () => {
  const { c, log, show } = capture();
  await c.start();
  log.ready = false;
  await show(1000, 0.5);
  assert.deepEqual([frames.length, log.sent.length, new Set(log.drawn)], [0, 0, new Set(["step"])], "it is drawn all the while: a film has to be sent to its place");
  log.ready = true;
  await show(1500, 0.5);
  assert.deepEqual(log.sent.slice(0, 2).map((p) => [p.config, p.key]), [[true, false], [false, true]]);
  assert.ok(Math.abs(log.sent[1].at - (1500 + AHEAD)) < 40, `${log.sent[1].at}`);
  // After that nothing is waited for: a film may be loaded at any time.
  log.ready = false;
  const before = frames.length;
  await show(2000, 0.5);
  assert.equal(frames.length - before, 15);
  await c.stop();
});

test("what does not open is waited for no longer than a moment", async () => {
  const { c, log, show } = capture();
  await c.start();
  log.ready = false;
  await show(1000, 1.4);
  assert.equal(frames.length, 0);
  await show(2400, 0.6);
  const [, first] = log.sent;
  assert.ok(Math.abs(first.at - (2500 + AHEAD)) < 50, `${first.at}`);
  assert.deepEqual(log.fails, []);
  await c.stop();
});

test("at the end the rest is sent and all is given back", async () => {
  const { c, log, show } = capture();
  await c.start();
  encoders[0].hold = true;
  await show(1000, 0.2);
  assert.equal(log.sent.length, 0);
  await c.stop();
  assert.equal(log.sent.filter((p) => !p.config).length, 6);
  assert.deepEqual([encoders[0].state, log.gone, log.fails], ["closed", 1, []]);
  const drawn = log.drawn.length;
  c.tick(9000);
  await c.stop();
  assert.deepEqual([log.drawn.length, log.gone], [drawn, 1]);
});

test("stopped while it starts it draws nothing", async () => {
  const { c, log } = capture();
  const started = c.start();
  await c.stop();
  await started;
  assert.deepEqual([log.scenes, encoders.length, log.fails], [0, 0, []]);
});

test("without H.264 it is said in words", async () => {
  Encoder.has = [];
  const { c, log } = capture();
  await c.start();
  assert.deepEqual([log.fails, log.scenes], [["Запись видео работает на macOS 13.3 и новее"], 0]);
  // (An old system has no encoder at all.)
  delete world.VideoEncoder;
  const old = capture();
  await old.c.start();
  assert.deepEqual(old.log.fails, [noEncoder(true)]);
  assert.match(noEncoder(false), /Microsoft Edge WebView2/);
});

test("another profile is taken where the first is missing", async () => {
  Encoder.has = ["avc1.640028"];
  const { c, log } = capture({ ...PLAN, width: 1920, height: 1080, kbps: 6000 });
  await c.start();
  assert.deepEqual([encoders[0].config.codec, log.fails], ["avc1.640028", []]);
  await c.stop();
});

test("a slow encoder gets fewer pictures, a frame to begin from still in time", async () => {
  const { c, log, show } = capture();
  await c.start();
  await show(1000, 1);
  encoders[0].encodeQueueSize = 9;
  const before = frames.length;
  await show(2000, 1.5);
  assert.equal(frames.length, before, "not even drawn");
  encoders[0].encodeQueueSize = 0;
  await show(3500, 1);
  const keys = log.sent.filter((p) => p.key).map((p) => p.at);
  assert.equal(keys.length, 2);
  assert.ok(Math.abs(keys[1] - keys[0] - 2500) < 40, "by time, not by the number of frames");
  await c.stop();
});

test("after a batch was lost it begins anew, with how to read it", async () => {
  const { c, log, show } = capture();
  await c.start();
  log.refuse = true;
  await show(1000, 0.5);
  assert.equal(log.sent.length, 0);
  log.refuse = false;
  await show(1500, 0.5);
  // (The very first batch was lost, and with it what the encoder says once.)
  assert.deepEqual(log.sent.slice(0, 2).map((p) => [p.config, p.key]), [[true, false], [false, true]]);
  assert.deepEqual(log.sent[0].data, [1, 77, 0, 31]);
  const numbers = log.sent.slice(1).map((p) => p.data[1]);
  assert.deepEqual(numbers, numbers.map((_, i) => numbers[0] + i), "none is missing after it");
  assert.deepEqual(log.fails, []);
  await c.stop();
});

test("what was in the encoder while a batch was lost is of no use", async () => {
  const { c, log } = capture();
  await c.start();
  const [encoder] = encoders;
  log.refuse = true;
  c.tick(1000);
  encoder.hold = true;
  c.tick(1034);
  c.tick(1067);
  await settled();
  await settled();
  log.refuse = false;
  encoder.give();
  await settled();
  await settled();
  assert.equal(log.sent.length, 0, "they are read by the one before");
  encoder.hold = false;
  c.tick(1100);
  await settled();
  await settled();
  assert.deepEqual(log.sent.map((p) => [p.config, p.key]), [[true, false], [false, true]]);
  await c.stop();
});

test("why pictures were lost is told, once until they get through again", async () => {
  const { c, log, show } = capture();
  await c.start();
  await show(1000, 0.2);
  assert.deepEqual(log.lost, []);
  log.refuse = true;
  await show(1200, 0.5);
  assert.deepEqual(log.lost, ["no"]);
  log.refuse = false;
  await show(1700, 0.5);
  assert.deepEqual(log.lost, ["no"]);
  log.refuse = true;
  await show(2200, 0.5);
  assert.deepEqual([log.lost, log.fails], [["no", "no"], []]);
  // The recording is over: its end is told of anyway.
  log.refuse = false;
  await show(2700, 0.2);
  encoders[0].hold = true;
  await show(2900, 0.2);
  log.refuse = true;
  await c.stop();
  assert.equal(log.lost.length, 2);
});

test("an encoder that breaks down ends the recording, once", async () => {
  const { c, log, show } = capture();
  await c.start();
  await show(1000, 0.2);
  encoders[0].breakDown();
  encoders[0].breakDown();
  await show(1300, 0.2);
  assert.equal(log.fails.length, 1);
  assert.match(log.fails[0], /^Запись видео остановлена: .*no more/);
  assert.equal(log.gone, 1);
});

test("a scene that cannot be made is told of in its own words", async () => {
  const fails: string[] = [];
  const c = new Capture(PLAN, { clock: async () => 0, push: async () => {}, fail: (m) => fails.push(m), lost: () => {}, scene: () => { throw "WebGL 2 недоступен, картинку не нарисовать"; } }, true);
  await c.start();
  assert.deepEqual(fails, ["Запись видео не началась: WebGL 2 недоступен, картинку не нарисовать"]);
});
