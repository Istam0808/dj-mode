// Recording the picture into a file: the app keeps the session, the sound and
// the file, the main window draws and compresses the picture while the app
// says so ("video-out"). What is recorded is what the output window shows, and
// it need not be open.
import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/api";
import { fileStamp, formatBytes, formatDuration } from "../lib/format";
import { inFolder } from "../lib/podcastInfo";
import { useStore } from "../lib/store";
import type { VideoOutEnded, VideoOutSettings, VideoOutStatus } from "../lib/types";
import { Capture, encoderConfig, noEncoder } from "./capture";
import { useVideo } from "./feed";
import { feedStage, Stage } from "./stage";

export const SIZES = [720, 1080] as const;

interface VideoOutState {
  settings: VideoOutSettings;
  status: VideoOutStatus;
  /** Heights the system's encoder takes; null: not asked yet. */
  sizes: number[] | null;
  /** Being started or stopped. */
  busy: boolean;
}

const IDLE: VideoOutStatus = { capture: null, file: null, fps: 0, note: null };

export const useVideoOut = create<VideoOutState>()(() => ({ settings: { size: 720, microphone: false }, status: IDLE, sizes: null, busy: false }));

const isMac = navigator.userAgent.includes("Mac");
export const cannotRecord = noEncoder(isMac);
const fail = (e: unknown) => useStore.getState().notify(String(e));

let asked: Promise<number[]> | null = null;
/** Which sizes can be recorded here; none without H.264. */
export function checkEncoder(): Promise<number[]> {
  asked ??= (async () => {
    const can = await Promise.all(SIZES.map((height) => encoderConfig({ width: (height * 16) / 9, height, fps: 30, kbps: 4500 })));
    const sizes = SIZES.filter((_, i) => can[i]);
    useVideoOut.setState({ sizes });
    return sizes;
  })();
  return asked;
}

export async function setVideoOut(change: Partial<VideoOutSettings>) {
  const was = useVideoOut.getState().settings;
  const settings = { ...was, ...change };
  useVideoOut.setState({ settings });
  try {
    await api.videoOutSet(settings);
  } catch (e) {
    useVideoOut.setState({ settings: was });
    fail(e);
  }
}

export async function startVideoOut(sink: "file") {
  const { busy, status, settings } = useVideoOut.getState();
  if (busy || status[sink]) return;
  useVideoOut.setState({ busy: true });
  try {
    if (!(await checkEncoder()).includes(settings.size)) throw settings.size === 1080 && useVideoOut.getState().sizes?.length ? "Кодер системы не берёт 1920×1080 — выберите 1280×720" : cannotRecord;
    // (That it runs is told by "video-out".)
    await api.videoOutStart(sink, fileStamp());
  } catch (e) {
    fail(e);
  } finally {
    useVideoOut.setState({ busy: false });
  }
}

export async function stopVideoOut(sink: "file") {
  const { busy, status } = useVideoOut.getState();
  if (busy || !status[sink]) return;
  useVideoOut.setState({ busy: true });
  await api.videoOutStop(sink).catch(fail);
  useVideoOut.setState({ busy: false });
}

// ------------------------------------------------------------ the picture --

/** The stage of a recording, on no page, fed as the output window's is. */
function scene(width: number, height: number) {
  const stage = new Stage(document.createElement("canvas"), document.createElement("div"), { record: { width, height } });
  if (!stage.works) {
    stage.destroy();
    throw "WebGL 2 недоступен, картинку не нарисовать";
  }
  // The panel may be closed, and the film would be seen to have no camera only
  // when it is played.
  stage.onNote = (problem) => {
    const text = `${problem}. Видео пишется без неё`;
    api.videoLog(text);
    useStore.getState().notify(text);
  };
  const stop = feedStage(stage);
  return {
    step: (now: number) => stage.step(now),
    ready: () => useVideo.getState().ready && stage.ready,
    paint: (x: CanvasRenderingContext2D, now: number) => stage.paint(x, now),
    destroy: () => {
      stop();
      stage.destroy();
    },
  };
}

/** Calls `tick` for every frame of the screen, and by a timer that goes on
 * while the window is covered or minimised and has none. */
function drive(tick: (now: number) => void): () => void {
  let last = performance.now();
  let frame = 0;
  const each = (now: number) => {
    frame = requestAnimationFrame(each);
    last = performance.now();
    tick(now);
  };
  frame = requestAnimationFrame(each);
  let timer: Worker | null = null;
  try {
    timer = new Worker(new URL("./ticker.ts", import.meta.url), { type: "module" });
    timer.onmessage = () => {
      const now = performance.now();
      if (now - last > 100) tick(now);
    };
  } catch (e) {
    // Then only while the window is seen.
    console.warn(e);
  }
  return () => {
    cancelAnimationFrame(frame);
    timer?.terminate();
  };
}

let running: { capture: Capture; halt(): void } | null = null;

/** Draw for the session the app has now, or stop. */
function follow(status: VideoOutStatus) {
  useVideoOut.setState({ status });
  const plan = status.capture;
  if (running && running.capture.session !== plan?.session) {
    running.halt();
    void running.capture.stop();
    running = null;
  }
  if (!plan || running) return;
  const capture = new Capture(plan, {
    clock: api.videoOutClock,
    push: api.videoOutPush,
    // (The app ends the session and says why.)
    fail: (message) => void api.videoOutFail(message).catch(() => fail(message)),
    lost: fail,
    scene,
  });
  running = { capture, halt: drive(capture.tick) };
  void capture.start();
}

function ended({ sink, file, folder, secs, bytes, error }: VideoOutEnded) {
  if (sink !== "file") return;
  const { notify } = useStore.getState();
  const show = file && secs > 0 ? { label: "Показать", run: () => void api.reveal(inFolder(folder, file)).catch(fail) } : undefined;
  if (error) notify(error, show);
  else if (show) notify(`Видео сохранено: ${file} — ${formatDuration(secs)}, ${formatBytes(bytes)}`, show);
}

let installed: Promise<void> | null = null;

/** Once, in the main window. After it was loaded anew a recording goes on. */
export function installVideoOut(): Promise<void> {
  installed ??= (async () => {
    await listen<VideoOutStatus>("video-out", (e) => follow(e.payload));
    await listen<VideoOutEnded>("video-out-ended", (e) => ended(e.payload));
    const now = await api.videoOutGet();
    if (!now) return;
    useVideoOut.setState({ settings: now.settings });
    follow(now.status);
  })();
  return installed;
}
