import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { startVideoFeed, useVideo } from "./feed";
import { SingerScreen } from "./singerScreen";
import { VideoStage } from "./VideoStage";

type Screen = "video" | "singer";

/**
 * What both windows do: connect to the app, hide the cursor after a moment
 * without moving, double click or F for the full screen, Esc to leave it.
 */
function useOutputWindow(screen: Screen) {
  const [idle, setIdle] = useState(false);
  const [hint, setHint] = useState(true);
  useEffect(() => {
    document.documentElement.classList.add("video-window");
    startVideoFeed().catch((e) => api.videoLog(`${screen === "singer" ? "экран певца: " : ""}не подключиться к приложению: ${e}`));
    const t = setTimeout(() => setHint(false), 4000);
    return () => clearTimeout(t);
  }, [screen]);
  useEffect(() => {
    let timer = setTimeout(() => setIdle(true), 2000);
    const moved = () => {
      setIdle(false);
      clearTimeout(timer);
      timer = setTimeout(() => setIdle(true), 2000);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") api.videoFullscreen(false, screen);
      else if (e.key === "f" || e.key === "F" || e.key === "Enter") api.videoFullscreen(undefined, screen);
    };
    window.addEventListener("mousemove", moved);
    window.addEventListener("keydown", key);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("mousemove", moved);
      window.removeEventListener("keydown", key);
    };
  }, [screen]);
  return { idle, hint, full: () => api.videoFullscreen(undefined, screen) };
}

const HINT = "Двойной клик или F — во весь экран, Esc — выйти";

/** The output window: the picture for a screen or projector. */
export function VideoOutput() {
  const ready = useVideo((s) => s.ready);
  const { idle, hint, full } = useOutputWindow("video");
  return (
    <div className={`video-out ${idle ? "idle" : ""}`} onDoubleClick={full}>
      {ready && <VideoStage />}
      {hint && <div className="video-hint">{HINT}</div>}
    </div>
  );
}

/** The singer's screen: the lyrics alone, for a monitor in front of the singer. */
export function SingerOutput() {
  const ready = useVideo((s) => s.ready);
  const media = useVideo((s) => s.media);
  const karaoke = useVideo((s) => s.karaoke);
  const { idle, hint, full } = useOutputWindow("singer");
  const box = useRef<HTMLDivElement>(null);
  const screen = useRef<SingerScreen | null>(null);
  useEffect(() => {
    if (!ready || !box.current) return;
    const s = new SingerScreen(box.current);
    const v = useVideo.getState();
    s.setMedia(v.media);
    s.setKaraoke(v.karaoke);
    screen.current = s;
    return () => {
      s.destroy();
      screen.current = null;
    };
  }, [ready]);
  useEffect(() => screen.current?.setMedia(media), [media]);
  useEffect(() => screen.current?.setKaraoke(karaoke), [karaoke]);
  return (
    <div className={`video-out singer-out ${idle ? "idle" : ""}`} onDoubleClick={full}>
      <div className="singer-screen" ref={box} />
      {hint && <div className="video-hint">{HINT}</div>}
    </div>
  );
}
