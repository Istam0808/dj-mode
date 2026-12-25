import { useEffect, useRef } from "react";
import { feedStage, Stage } from "./stage";

/** The mixed picture, filling its box. */
export function VideoStage({ preview = false, onNote }: { preview?: boolean; onNote?: (text: string) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const overlay = useRef<HTMLDivElement>(null);
  const stage = useRef<Stage | null>(null);
  useEffect(() => {
    const st = new Stage(canvas.current!, overlay.current!, { preview });
    stage.current = st;
    const stop = feedStage(st);
    return () => {
      stop();
      st.destroy();
      stage.current = null;
    };
  }, [preview]);
  useEffect(() => {
    if (stage.current) stage.current.onNote = onNote ?? (() => {});
  }, [onNote]);
  return (
    <div className={`video-stage ${preview ? "preview" : ""}`}>
      <canvas ref={canvas} />
      <div ref={overlay} className="video-overlay" />
    </div>
  );
}
