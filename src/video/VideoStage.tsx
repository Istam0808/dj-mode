import { useEffect, useRef } from "react";
import { useVideo } from "./feed";
import { Stage } from "./stage";

/** The mixed picture, filling its box. */
export function VideoStage({ preview = false, onNote }: { preview?: boolean; onNote?: (text: string) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const overlay = useRef<HTMLDivElement>(null);
  const stage = useRef<Stage | null>(null);
  const settings = useVideo((s) => s.settings);
  const media = useVideo((s) => s.media);
  const manual = useVideo((s) => s.manual);
  const karaoke = useVideo((s) => s.karaoke);
  const message = useVideo((s) => s.message);
  const slide = useVideo((s) => s.slide);
  const overlays = useVideo((s) => s.overlays);
  useEffect(() => {
    const st = new Stage(canvas.current!, overlay.current!, { preview });
    stage.current = st;
    const v = useVideo.getState();
    st.setSettings(v.settings);
    st.setMedia(v.media);
    st.setManual(v.manual);
    st.setKaraoke(v.karaoke);
    st.setMessage(v.message);
    st.setSlide(v.slide);
    st.setOverlays(v.overlays);
    return () => {
      st.destroy();
      stage.current = null;
    };
  }, [preview]);
  useEffect(() => {
    if (stage.current) stage.current.onNote = onNote ?? (() => {});
  }, [onNote]);
  useEffect(() => stage.current?.setSettings(settings), [settings]);
  useEffect(() => stage.current?.setMedia(media), [media]);
  useEffect(() => stage.current?.setManual(manual), [manual]);
  useEffect(() => stage.current?.setKaraoke(karaoke), [karaoke]);
  useEffect(() => stage.current?.setMessage(message), [message]);
  useEffect(() => stage.current?.setSlide(slide), [slide]);
  useEffect(() => stage.current?.setOverlays(overlays), [overlays]);
  return (
    <div className={`video-stage ${preview ? "preview" : ""}`}>
      <canvas ref={canvas} />
      <div ref={overlay} className="video-overlay" />
    </div>
  );
}
