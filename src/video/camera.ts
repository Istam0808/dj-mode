// The camera as the picture. A window opens each camera once, however many
// stages show it, and turns it off when the last of them lets go: its light
// must not stay on for nothing. Nothing of it is kept or sent from here.
// No Tauri here: tested with node and a made-up camera.
import { create } from "zustand";
import { closeVideo, silentVideo } from "./player.ts";

/** What this window knows of the cameras, for the panel. */
export const useCamera = create<{
  /** One is running in this window. */
  on: boolean;
  /** Why there is no picture, in words. */
  problem: string | null;
  /** The system tells their names only after it has let one be used. */
  names: string[];
}>()(() => ({ on: false, problem: null, names: [] }));

/** Hears why a camera has no picture; null: it has one. */
type Hear = (problem: string | null) => void;

interface Shared {
  name: string;
  /** What it calls itself, once it was open: "the system's choice" may be
   * another one the next time. */
  label: string;
  /** Those who hold it. */
  users: Set<Hear>;
  video: HTMLVideoElement;
  stream: MediaStream | null;
  opened: Promise<void>;
  /** Why it has no picture any more. */
  problem: string | null;
  /** It was unplugged: tried again when a device comes. */
  lost: boolean;
}

const shared = new Map<string, Shared>();
/** Those that want a camera and could not get it. */
const waiting = new Set<CameraUse>();
const GONE = "Камера отключена";
const WISH = { width: { ideal: 1280 }, height: { ideal: 720 }, frameRate: { ideal: 30 } };

const isMac = () => navigator.userAgent.includes("Mac");
const tell = () => useCamera.setState({ on: [...shared.values()].some((s) => s.stream) });
const stop = (stream: MediaStream | null) => stream?.getTracks().forEach((t) => t.stop());

/** Why a camera did not open. `kind`: the name of the browser's error. */
export function cameraProblem(kind: string, message: string, name: string, mac: boolean): string {
  switch (kind) {
    case "NotAllowedError":
    case "SecurityError":
      return `Камера закрыта для DJ Mode: ${mac ? "«Системные настройки» → «Конфиденциальность и безопасность»" : "«Параметры» → «Конфиденциальность»"} → «Камера»`;
    case "NotFoundError":
    case "OverconstrainedError":
      return name ? `Камера «${name}» не найдена` : "Камера не найдена";
    case "NotReadableError":
    case "AbortError":
      return "Камера занята другой программой";
  }
  return `Камера не открылась: ${message}`;
}

async function cameras(): Promise<MediaDeviceInfo[]> {
  const all = await navigator.mediaDevices.enumerateDevices().catch(() => []);
  return all.filter((d) => d.kind === "videoinput");
}

async function refreshNames() {
  const names = (await cameras()).map((d) => d.label).filter(Boolean);
  // (Without a camera in use the names may be kept back: those known stay.)
  if (names.length) useCamera.setState({ names: [...new Set(names)] });
}

/** A stream of the camera called `name` ("": the system's choice). */
async function ask(name: string): Promise<MediaStream> {
  const get = (id?: string) => navigator.mediaDevices.getUserMedia({ audio: false, video: id ? { ...WISH, deviceId: { exact: id } } : WISH });
  if (!name) return get();
  // By name: the numbers a web view gives to cameras change.
  const none = () => Object.assign(new Error(), { name: "NotFoundError" });
  const known = await cameras();
  const id = known.find((d) => d.label === name)?.deviceId;
  if (id) return get(id);
  // (Not some other one: it may look where the hall should not.)
  if (known.some((d) => d.label)) throw none();
  const any = await get();
  if (any.getVideoTracks()[0]?.label === name) return any;
  stop(any);
  const now = (await cameras()).find((d) => d.label === name)?.deviceId;
  if (!now) throw none();
  return get(now);
}

async function open(s: Shared) {
  if (!navigator.mediaDevices?.getUserMedia) throw "Эта система не даёт окну камеру";
  // One that was open comes back itself, or none does.
  const stream = await ask(s.label || s.name).catch((e: Error) => {
    if (s.label && (e?.name === "NotFoundError" || e?.name === "OverconstrainedError")) throw GONE;
    throw cameraProblem(e?.name, e?.message || String(e), s.name, isMac());
  });
  // Unplugged and let go of meanwhile.
  if (shared.get(s.name) !== s) return stop(stream);
  const track = stream.getVideoTracks()[0];
  s.stream = stream;
  s.label = track?.label ?? "";
  s.lost = false;
  track?.addEventListener("ended", () => s.stream === stream && lose(s));
  s.video.srcObject = stream;
  void s.video.play().catch(() => {});
  say(s, null);
  tell();
  void refreshNames();
}

/** To the panel and to all who hold it. */
function say(s: Shared, problem: string | null) {
  s.problem = problem;
  useCamera.setState({ problem });
  for (const hear of [...s.users]) hear(problem);
}

function lose(s: Shared) {
  stop(s.stream);
  s.stream = null;
  s.lost = true;
  // Its last picture must not stay on the screen as if it were live.
  s.video.srcObject = null;
  say(s, GONE);
  tell();
}

function close(s: Shared) {
  shared.delete(s.name);
  stop(s.stream);
  s.stream = null;
  s.video.srcObject = null;
  closeVideo(s.video);
  if (!shared.size) useCamera.setState({ problem: null });
  tell();
}

let listening = false;
/** A camera was plugged in, or out: one new try for each that is missing. */
function listen() {
  if (listening || !navigator.mediaDevices?.addEventListener) return;
  listening = true;
  navigator.mediaDevices.addEventListener("devicechange", () => {
    void refreshNames();
    for (const s of shared.values()) {
      if (!s.lost) continue;
      s.lost = false;
      open(s).catch((problem: string) => {
        s.lost = true;
        if (shared.get(s.name) === s) say(s, problem);
      });
    }
    for (const use of [...waiting]) use.again();
  });
}

/** The camera called `name` ("": the system's choice), shared by all who ask
 * for it in this window. Fails with words to show; `hear` is told how it is
 * once it is open, and of every change after that. */
export async function acquireCamera(name: string, hear: Hear = () => {}): Promise<{ video: HTMLVideoElement; release(): void }> {
  listen();
  let s = shared.get(name);
  if (!s) {
    s = { name, label: "", users: new Set(), video: silentVideo(), stream: null, opened: Promise.resolve(), problem: null, lost: false };
    shared.set(name, s);
    useCamera.setState({ problem: null });
    s.opened = open(s);
  }
  const mine = s;
  const user: Hear = (problem) => hear(problem);
  mine.users.add(user);
  const release = () => {
    if (mine.users.delete(user) && !mine.users.size) close(mine);
  };
  try {
    await mine.opened;
    // (Another stage may have been holding it since before it was unplugged.)
    user(mine.problem);
  } catch (e) {
    release();
    useCamera.setState({ problem: String(e) });
    throw e;
  }
  return { video: mine.video, release };
}

/** A stage's hold on the camera: it says which one it wants, or none. */
export class CameraUse {
  private name: string | null = null;
  private held: Awaited<ReturnType<typeof acquireCamera>> | null = null;
  private fresh = false;
  /** Why there is no picture, as told the last time. */
  private problem: string | null = null;
  private onProblem: (text: string) => void;

  /** `onProblem`: it did not open, or was unplugged. */
  constructor(onProblem: (text: string) => void = () => {}) {
    this.onProblem = onProblem;
  }

  /** `null`: no camera. */
  want(name: string | null) {
    if (name === this.name) return;
    this.name = name;
    this.problem = null;
    waiting.delete(this);
    this.held?.release();
    this.held = null;
    if (name !== null) void this.take(name);
  }

  /** After a failure: try once more. */
  again() {
    waiting.delete(this);
    if (this.name !== null && !this.held) void this.take(this.name);
  }

  /** Its picture, once there is one; `null` also while it is unplugged. */
  get video(): HTMLVideoElement | null {
    const v = this.held?.video;
    return v && v.readyState >= 2 && v.videoWidth > 0 ? v : null;
  }

  /** It is wanted and may still come: nothing is known to be wrong. */
  get opening(): boolean {
    return this.name !== null && !this.problem && !this.video;
  }

  /** Whether it has a new picture since this was asked the last time. */
  news(): boolean {
    const was = this.fresh;
    this.fresh = false;
    return was || !this.held?.video.requestVideoFrameCallback;
  }

  private hear(problem: string | null) {
    // (Every new device is a new try: the same answer to it is no news.)
    if (problem === this.problem) return;
    this.problem = problem;
    if (problem) this.onProblem(problem);
  }

  private async take(name: string) {
    try {
      const held = await acquireCamera(name, (problem) => this.name === name && this.hear(problem));
      // Another choice was made while the system asked for permission.
      if (this.name !== name || this.held) return held.release();
      this.held = held;
      const each = () => {
        if (this.held !== held) return;
        this.fresh = true;
        held.video.requestVideoFrameCallback?.(each);
      };
      each();
    } catch (e) {
      if (this.name !== name) return;
      waiting.add(this);
      this.hear(String(e));
    }
  }
}
