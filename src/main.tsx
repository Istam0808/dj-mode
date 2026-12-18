import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";
import { SingerOutput, VideoOutput } from "./video/VideoOutput";

/** The video output window and the singer's screen load the same page. */
function windowLabel(): string {
  try {
    return (window as unknown as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } }).__TAURI_INTERNALS__?.metadata?.currentWindow?.label ?? "main";
  } catch {
    return "main";
  }
}

const label = windowLabel();
createRoot(document.getElementById("root")!).render(<StrictMode>{label === "video" ? <VideoOutput /> : label === "singer" ? <SingerOutput /> : <App />}</StrictMode>);
