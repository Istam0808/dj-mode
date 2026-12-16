import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";
import { VideoOutput } from "./video/VideoOutput";

/** The video output window loads the same page. */
function windowLabel(): string {
  try {
    return (window as unknown as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } }).__TAURI_INTERNALS__?.metadata?.currentWindow?.label ?? "main";
  } catch {
    return "main";
  }
}

createRoot(document.getElementById("root")!).render(<StrictMode>{windowLabel() === "video" ? <VideoOutput /> : <App />}</StrictMode>);
