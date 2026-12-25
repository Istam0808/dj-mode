import { useEffect } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api } from "./lib/api";
import { installControlUi } from "./lib/controlUi";
import { installKeyboard } from "./lib/keyboard";
import { startMixwatch } from "./lib/mixwatch";
import { startPicks } from "./lib/picks";
import { dropOnSamplerPad } from "./lib/sampler";
import { dropOnBankPad, startScratch } from "./lib/scratchStore";
import { dropOnEditor } from "./lib/overlayEdit";
import { startBridge, useStore } from "./lib/store";
import { installVideoOut } from "./video/avout";
import { startVideoFeed } from "./video/feed";
import { Browser, DragGhost } from "./components/Browser";
import { Deck } from "./components/Deck";
import { Help } from "./components/Help";
import { Mixer } from "./components/Mixer";
import { Sampler } from "./components/Sampler";
import { ScratchBankEditor } from "./components/ScratchBankEditor";
import { ScratchEditor } from "./components/ScratchEditor";
import { Controllers } from "./components/Controllers";
import { DownloadsTray } from "./components/DownloadsTray";
import { LinkCard, useLinkPaste } from "./components/LinkCard";
import { Settings } from "./components/Settings";
import { ThemeEditor } from "./components/ThemeEditor";
import { TopBar } from "./components/TopBar";
import { UpdateBanner } from "./components/UpdateBanner";
import { AnnounceWindow } from "./components/AnnouncePanel";
import { ScheduleWindow } from "./components/SchedulePanel";
import { PodcastWindow } from "./components/PodcastPanel";
import { WaveformStrip } from "./components/WaveformStrip";

/** Files a deck plays: audio, video clips, karaoke ZIPs. */
const AUDIO_RE = /\.(mp3|wav|wave|flac|ogg|oga|opus|m4a|mp4|m4v|mov|webm|mkv|mka|aac|aif|aiff|aifc|caf|alac|zip)$/i;

/** Files dropped from Finder / Explorer: onto a deck loads, elsewhere adds folders. */
function useOsDrop() {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type !== "drop") return;
        const { paths, position } = event.payload;
        const dpr = window.devicePixelRatio || 1;
        if (dropOnEditor(paths, position.x / dpr, position.y / dpr)) return;
        const el = document.elementFromPoint(position.x / dpr, position.y / dpr);
        const deck = el?.closest("[data-deck]")?.getAttribute("data-deck");
        const audio = paths.find((p) => AUDIO_RE.test(p));
        if (audio && dropOnSamplerPad(el, audio)) return;
        if (audio && dropOnBankPad(el, audio)) return;
        if (deck != null && audio) {
          useStore.getState().loadTrack(Number(deck), audio);
          return;
        }
        for (const p of paths) {
          if (!AUDIO_RE.test(p)) api.addFolder(p).catch(() => undefined);
        }
        if (audio && deck == null) useStore.getState().notify("Перетащите файл на деку или на пэд сэмплера");
      })
      .then((u) => {
        if (cancelled) u();
        else unlisten = u;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}

/** Two decks either side of the mixer, or four: A over C, B over D. */
function Decks() {
  const four = useStore((s) => s.fourDecks);
  return (
    <main className={`decks ${four ? "four" : ""}`}>
      <Deck deck={0} />
      {four && <Deck deck={2} />}
      <Mixer />
      <Deck deck={1} />
      {four && <Deck deck={3} />}
    </main>
  );
}

export default function App() {
  const toast = useStore((s) => s.toast);
  const toastAction = useStore((s) => s.toastAction);
  const sandbox = useStore((s) => s.status?.sandbox != null);
  const layout = useStore((s) => s.look.layout);
  useEffect(() => {
    startBridge().catch((e) => console.error(e));
    startVideoFeed().catch((e) => console.error(e));
    installVideoOut().catch((e) => console.error(e));
    const stopPicks = startPicks();
    const stopMix = startMixwatch();
    const stopKeys = installKeyboard();
    const stopScratch = startScratch();
    return () => {
      stopPicks();
      stopMix();
      stopKeys();
      stopScratch();
    };
  }, []);
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    installControlUi().then((u) => {
      if (cancelled) u();
      else unlisten = u;
    }, console.error);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  useOsDrop();
  useLinkPaste();

  return (
    <div className={`app ${sandbox ? "sandbox" : ""}`} data-layout={layout} onContextMenu={(e) => e.preventDefault()}>
      <TopBar />
      <WaveformStrip />
      <Decks />
      <div className="bottom">
        <Browser />
        <Sampler />
      </div>
      <DragGhost />
      <Settings />
      <ThemeEditor />
      <Help />
      <ScratchEditor />
      <ScratchBankEditor />
      <Controllers />
      <AnnounceWindow />
      <ScheduleWindow />
      <PodcastWindow />
      <UpdateBanner />
      <LinkCard />
      <DownloadsTray />
      {toast && (
        <div className={`toast ${toastAction ? "with-action" : ""}`}>
          {toast}
          {toastAction && (
            <button
              className="small"
              onClick={() => {
                useStore.setState({ toast: null, toastAction: null });
                toastAction.run();
              }}
            >
              {toastAction.label}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
