import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { bootLook } from "./lib/theme";
import "./themes.css";
import "./styles.css";
import "./layouts.css";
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
// The windows for the screen and the singer have no theme.
if (label === "main") bootLook();
createRoot(document.getElementById("root")!).render(<StrictMode>{label === "video" ? <VideoOutput /> : label === "singer" ? <SingerOutput /> : <App />}</StrictMode>);
