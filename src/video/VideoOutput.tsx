import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { startVideoFeed, useVideo } from "./feed";
import { VideoStage } from "./VideoStage";

/** The output window: the picture for a screen or projector. */
export function VideoOutput() {
  const ready = useVideo((s) => s.ready);
  const [idle, setIdle] = useState(false);
  const [hint, setHint] = useState(true);
  useEffect(() => {
    document.documentElement.classList.add("video-window");
    startVideoFeed().catch((e) => api.videoLog(`не подключиться к приложению: ${e}`));
    const t = setTimeout(() => setHint(false), 4000);
    return () => clearTimeout(t);
  }, []);
  // The cursor goes after a moment without moving.
  useEffect(() => {
    let timer = setTimeout(() => setIdle(true), 2000);
    const moved = () => {
      setIdle(false);
      clearTimeout(timer);
      timer = setTimeout(() => setIdle(true), 2000);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") api.videoFullscreen(false);
      else if (e.key === "f" || e.key === "F" || e.key === "Enter") api.videoFullscreen();
    };
    window.addEventListener("mousemove", moved);
    window.addEventListener("keydown", key);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("mousemove", moved);
      window.removeEventListener("keydown", key);
    };
  }, []);
  return (
    <div className={`video-out ${idle ? "idle" : ""}`} onDoubleClick={() => api.videoFullscreen()}>
      {ready && <VideoStage />}
      {hint && <div className="video-hint">Двойной клик или F — во весь экран, Esc — выйти</div>}
    </div>
  );
}
