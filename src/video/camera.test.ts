// Run with `npm test`. The cameras are made up: no real one is ever asked.
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { acquireCamera, cameraProblem, CameraUse, useCamera } from "./camera.ts";

class Track {
  label: string;
  stopped = false;
  private heard: (() => void)[] = [];
  constructor(label: string) {
    this.label = label;
  }
  addEventListener(name: string, fn: () => void) {
    if (name === "ended") this.heard.push(fn);
  }
  stop() {
    this.stopped = true;
  }
  /** Pulled out of its socket. */
  end() {
    for (const fn of this.heard) fn();
  }
}

class Film {
  srcObject: unknown = null;
  videoWidth = 1280;
  videoHeight = 720;
  private next: (() => void) | null = null;
  get readyState() {
    return this.srcObject ? 4 : 0;
  }
  play = async () => {};
  pause() {}
  load() {}
  removeAttribute() {}
  requestVideoFrameCallback(fn: () => void) {
    this.next = fn;
  }
  /** A new picture of the camera. */
  frame() {
    const fn = this.next;
    this.next = null;
    fn?.();
  }
}

/** The system: its cameras, and what it was asked for. */
const system = {
  cameras: ["FaceTime HD", "Logitech C920"],
  asked: [] as { audio: unknown; video: { deviceId?: { exact: string } } }[],
  tracks: [] as Track[],
  films: [] as Film[],
  /** The name of the error to refuse with. */
  refuse: "",
  /** The user has not answered the system's question yet. */
  answer: null as Promise<void> | null,
  /** Names are told only after one was let in. */
  open: false,
};
const changed: (() => void)[] = [];
const devices = {
  addEventListener: (name: string, fn: () => void) => name === "devicechange" && changed.push(fn),
  enumerateDevices: async () => [
    { kind: "audioinput", deviceId: "m", label: "Микрофон" },
    ...system.cameras.map((label) => ({ kind: "videoinput", deviceId: `id ${label}`, label: system.open ? label : "" })),
  ],
  getUserMedia: async (wish: (typeof system.asked)[0]) => {
    system.asked.push(wish);
    await system.answer;
    if (system.refuse) throw Object.assign(new Error("not today"), { name: system.refuse });
    const exact = wish.video.deviceId?.exact;
    const label = exact ? system.cameras.find((c) => `id ${c}` === exact) : system.cameras[0];
    if (!label) throw Object.assign(new Error("none"), { name: exact ? "OverconstrainedError" : "NotFoundError" });
    system.open = true;
    const track = new Track(label);
    system.tracks.push(track);
    return { getTracks: () => [track], getVideoTracks: () => [track] };
  },
};
const world = globalThis as unknown as { document: unknown };
const give = (mediaDevices: unknown) => Object.defineProperty(globalThis, "navigator", { value: { userAgent: "Mac", mediaDevices }, configurable: true });

beforeEach(() => {
  Object.assign(system, { cameras: ["FaceTime HD", "Logitech C920"], asked: [], tracks: [], films: [], refuse: "", answer: null, open: false });
  world.document = {
    createElement: () => {
      const film = new Film();
      system.films.push(film);
      return film;
    },
  };
  give(devices);
});
const settled = () => new Promise((r) => setTimeout(r, 0));
const lit = () => system.tracks.filter((t) => !t.stopped).map((t) => t.label);
const plug = () => changed.forEach((fn) => fn());

// Whatever a test did, no camera stays on.
afterEach(() => assert.deepEqual(lit(), []));

test("one camera for all who show it, off with the last of them", async () => {
  const [a, b] = await Promise.all([acquireCamera(""), acquireCamera("")]);
  assert.equal(system.asked.length, 1);
  assert.equal(system.asked[0].audio, false, "never the microphone");
  assert.equal(a.video, b.video);
  assert.equal(useCamera.getState().on, true);
  await settled();
  assert.deepEqual(useCamera.getState().names, ["FaceTime HD", "Logitech C920"]);
  a.release();
  a.release();
  assert.deepEqual(lit(), ["FaceTime HD"]);
  b.release();
  assert.deepEqual([lit(), useCamera.getState().on], [[], false]);
});

test("a camera is found by its name", async () => {
  // The names are not told yet: one is opened to learn them, and closed.
  const c = await acquireCamera("Logitech C920");
  assert.deepEqual(lit(), ["Logitech C920"]);
  assert.deepEqual(system.asked.map((a) => a.video.deviceId?.exact), [undefined, "id Logitech C920"]);
  c.release();
  // Now they are.
  (await acquireCamera("Logitech C920")).release();
  assert.equal(system.asked.length, 3);
});

test("in place of one that is not there no other is turned on", async () => {
  await assert.rejects(acquireCamera("OBS"), (e) => e === "Камера «OBS» не найдена");
  assert.equal(useCamera.getState().problem, "Камера «OBS» не найдена");
  assert.deepEqual(lit(), []);
  const asked = system.asked.length;
  await assert.rejects(acquireCamera("OBS"));
  assert.equal(system.asked.length, asked, "its name is not among those known");
});

test("why there is no picture, in words", async () => {
  system.refuse = "NotAllowedError";
  await assert.rejects(acquireCamera(""), (e) => e === "Камера закрыта для DJ Mode: «Системные настройки» → «Конфиденциальность и безопасность» → «Камера»");
  assert.match(cameraProblem("NotAllowedError", "", "", false), /«Параметры» → «Конфиденциальность» → «Камера»/);
  assert.equal(cameraProblem("NotFoundError", "", "", true), "Камера не найдена");
  assert.equal(cameraProblem("NotReadableError", "", "", true), "Камера занята другой программой");
  assert.equal(cameraProblem("TypeError", "что-то", "", true), "Камера не открылась: что-то");
  give(undefined);
  await assert.rejects(acquireCamera(""), (e) => e === "Эта система не даёт окну камеру");
  assert.equal(useCamera.getState().on, false);
});

test("a stage takes the camera it wants, and gives it back", async () => {
  const use = new CameraUse();
  assert.equal(use.video, null);
  use.want("");
  use.want("");
  await settled();
  assert.equal(system.asked.length, 1);
  assert.ok(use.video);
  system.films[0].frame();
  assert.deepEqual([use.news(), use.news()], [true, false], "a picture is uploaded once");
  system.films[0].frame();
  assert.equal(use.news(), true);
  use.want("Logitech C920");
  await settled();
  assert.deepEqual(lit(), ["Logitech C920"]);
  use.want(null);
  assert.deepEqual([lit(), use.video], [[], null]);
});

test("another choice while the system asks: nothing stays on", async () => {
  let yes = () => {};
  system.answer = new Promise((r) => (yes = r));
  const use = new CameraUse();
  use.want("");
  use.want(null);
  yes();
  await settled();
  assert.deepEqual([system.tracks.length, lit(), use.video], [1, [], null]);
});

test("pulled out it says so, plugged in it goes on", async () => {
  const use = new CameraUse();
  use.want("");
  await settled();
  const { asked } = system;
  system.tracks[0].end();
  assert.deepEqual([useCamera.getState().problem, useCamera.getState().on, use.video], ["Камера отключена", false, null]);
  // It is back, but another program was faster.
  system.refuse = "NotReadableError";
  plug();
  await settled();
  assert.deepEqual([asked.length, useCamera.getState().problem], [2, "Камера занята другой программой"]);
  await settled();
  assert.equal(asked.length, 2, "it does not keep trying by itself");
  system.refuse = "";
  plug();
  await settled();
  assert.deepEqual([useCamera.getState().problem, useCamera.getState().on, !!use.video], [null, true, true]);
  system.films[0].frame();
  assert.equal(use.news(), true);
  use.want(null);
});

test("in place of the default one that was pulled out no other is turned on", async () => {
  const use = new CameraUse();
  use.want("");
  await settled();
  assert.deepEqual(lit(), ["FaceTime HD"]);
  // The system's choice is now the other one.
  system.cameras = ["Logitech C920"];
  system.tracks[0].end();
  plug();
  await settled();
  assert.deepEqual([lit(), use.video, useCamera.getState().problem], [[], null, "Камера отключена"]);
  assert.equal(system.asked.length, 1, "it is not even asked for");
  // It comes back itself, whichever the system would choose.
  system.cameras = ["Logitech C920", "FaceTime HD"];
  plug();
  await settled();
  assert.deepEqual([lit(), !!use.video, useCamera.getState().problem], [["FaceTime HD"], true, null]);
  use.want(null);
  // Chosen anew it is the system's choice again.
  use.want("");
  await settled();
  assert.deepEqual(lit(), ["Logitech C920"]);
  use.want(null);
});

test("each stage is told that it lost its camera, one that comes later too", async () => {
  const told: string[][] = [[], [], []];
  const [a, b, late] = told.map((list) => new CameraUse((text) => list.push(text)));
  a.want("");
  b.want("");
  assert.deepEqual([a.opening, late.opening], [true, false]);
  await settled();
  assert.deepEqual([a.opening, told], [false, [[], [], []]]);
  system.tracks[0].end();
  assert.deepEqual(told, [["Камера отключена"], ["Камера отключена"], []]);
  assert.equal(a.opening, false, "nothing to wait for");
  // A recording begins while the panel shows that there is none.
  late.want("");
  await settled();
  assert.deepEqual([told[2], late.opening], [["Камера отключена"], false]);
  b.want(null);
  plug();
  await settled();
  system.tracks[1].end();
  assert.deepEqual(told.map((list) => list.length), [2, 1, 2], "again, for it was there meanwhile");
  a.want(null);
  late.want(null);
});

test("one that was refused is told of once and tried again with a new device", async () => {
  const told: string[] = [];
  const use = new CameraUse((text) => told.push(text));
  system.refuse = "NotReadableError";
  use.want("");
  await settled();
  assert.deepEqual([told, use.video, use.opening], [["Камера занята другой программой"], null, false]);
  // (Headphones, say.)
  plug();
  await settled();
  assert.equal(told.length, 1, "the same answer is no news");
  system.refuse = "";
  plug();
  await settled();
  assert.ok(use.video);
  assert.equal(useCamera.getState().problem, null);
  use.want(null);
  // Nobody wants it any more.
  const asked = system.asked.length;
  plug();
  await settled();
  assert.equal(system.asked.length, asked);
});
