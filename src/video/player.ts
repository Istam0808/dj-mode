// Keeps a <video> in step with a deck: a deck's own film and the clips laid
// over it. What to do is decided in mixer.ts; here it is done.
import { syncStep } from "./mixer.ts";

/** One step (every frame) towards `at` seconds of the film, which goes at
 * `rate` while `playing`. `duration`: the film's, or a guess before it knows. */
export function keepTime(v: HTMLVideoElement, at: number, playing: boolean, rate: number, duration: number) {
  if (v.seeking) return;
  // Played to its end, play() would begin it anew, a moment too early: it
  // waits there until the time asked for is behind it.
  if (v.ended) {
    if (at < v.currentTime - 0.1) v.currentTime = at;
    return;
  }
  const step = syncStep(v.currentTime, v.paused, v.playbackRate, at, playing, rate, duration);
  if (step.kind === "seek") v.currentTime = step.to;
  else if (step.kind === "pause") v.pause();
  else if (step.kind === "rate") v.playbackRate = step.rate;
  else if (step.kind === "play") {
    v.playbackRate = step.rate;
    v.play().catch(() => {});
  }
}

/** A silent <video> for the picture, still without a file. */
export function silentVideo(): HTMLVideoElement {
  const v = document.createElement("video");
  v.muted = true;
  v.playsInline = true;
  v.preload = "auto";
  v.crossOrigin = "anonymous";
  v.disableRemotePlayback = true;
  return v;
}

/** Gives the file and the decoder back at once, not when it is swept up. */
export function closeVideo(v: HTMLVideoElement) {
  v.pause();
  v.removeAttribute("src");
  v.load();
}
