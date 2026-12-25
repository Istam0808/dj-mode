// What the video needs from the app, in both windows: the settings, what
// each deck's file offers, the video crossfader and the decks' state.
import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/api";
import type { DeckMedia, DeckOverlays, EngineSnapshot, KaraokeState, SlideView, VideoSettings } from "../lib/types";
import { carried, heardDecks } from "./mixer";

export const DECKS = 4;

export interface VideoFeed {
  ready: boolean;
  settings: VideoSettings;
  open: boolean;
  /** The singer's screen is open. */
  singerOpen: boolean;
  manual: number;
  media: (DeckMedia | null)[];
  transitions: string[];
  effects: string[];
  visuals: string[];
  /** The singers' queue, for the list between songs. */
  karaoke: KaraokeState | null;
  /** Words the event scheduler shows on the screen. */
  message: string | null;
  /** The slide on the screen now, and whether films make way for it. */
  slide: SlideView;
  /** What the video editor put over each deck's track. */
  overlays: DeckOverlays[];
}

const SETTINGS: VideoSettings = {
  mix: "audio",
  transition: "fade",
  fx: [],
  source: "visuals",
  camera: "",
  visual: "rings",
  lyrics: true,
  titles: true,
  singers: true,
  overlays: true,
  slides: { folder: null, every: 8, unit: "secs", fade: 1, shuffle: false },
};
const NO_SLIDE: SlideView = { on: false, path: null, next: null, count: 0, problem: null };
const NO_OVERLAYS: DeckOverlays[] = Array.from({ length: DECKS }, () => ({ trackId: 0, overlays: [] }));

export const useVideo = create<VideoFeed>(() => ({
  ready: false,
  settings: SETTINGS,
  open: false,
  singerOpen: false,
  manual: 0,
  media: Array.from({ length: DECKS }, () => null),
  transitions: [],
  effects: [],
  visuals: [],
  karaoke: null,
  message: null,
  slide: NO_SLIDE,
  overlays: NO_OVERLAYS,
}));

/** The latest engine status, for the picture (not React state). Its decks
 * are as the hall hears them. */
export const deckFeed = {
  status: null as EngineSnapshot | null,
  receivedAt: 0,
};

/** Where a deck's track is (seconds), between status updates. */
export function deckPosition(deck: number, now = performance.now()): number {
  const d = deckFeed.status?.decks[deck];
  return d ? carried(d, Math.min((now - deckFeed.receivedAt) / 1000, 0.1)) : 0;
}

let started: Promise<void> | null = null;

/** Listen once per window. */
export function startVideoFeed(): Promise<void> {
  started ??= (async () => {
    await listen<EngineSnapshot>("engine-status", (e) => {
      deckFeed.status = { ...e.payload, decks: heardDecks(e.payload.decks, e.payload.sandbox, deckFeed.status?.decks) };
      deckFeed.receivedAt = performance.now();
    });
    await listen<{ deck: number; media: DeckMedia | null }>("deck-media", (e) => {
      useVideo.setState((s) => ({ media: s.media.map((m, i) => (i === e.payload.deck ? e.payload.media : m)) }));
    });
    await listen<VideoSettings>("video-settings", (e) => useVideo.setState({ settings: e.payload }));
    await listen<boolean>("video-window", (e) => useVideo.setState({ open: e.payload }));
    await listen<boolean>("singer-window", (e) => useVideo.setState({ singerOpen: e.payload }));
    await listen<number>("video-mix", (e) => useVideo.setState({ manual: e.payload }));
    await listen<KaraokeState>("karaoke", (e) => useVideo.setState({ karaoke: e.payload }));
    await listen<string | null>("video-message", (e) => useVideo.setState({ message: e.payload }));
    await listen<SlideView>("video-slide", (e) => useVideo.setState({ slide: e.payload }));
    await listen<DeckOverlays & { deck: number }>("deck-overlays", ({ payload: { deck, ...now } }) => {
      useVideo.setState((s) => ({ overlays: s.overlays.map((o, i) => (i === deck ? now : o)) }));
    });
    api.karaokeGet().then((karaoke) => useVideo.setState({ karaoke }), console.warn);
    const v = await api.videoGet();
    useVideo.setState({
      ready: true,
      settings: { ...SETTINGS, ...v.settings },
      open: v.open,
      singerOpen: v.singer,
      manual: v.manual,
      media: v.media.map((m) => (m.path ? m : null)),
      transitions: v.transitions,
      effects: v.effects,
      visuals: v.visuals,
      message: v.message ?? null,
      slide: v.slide ?? NO_SLIDE,
      overlays: NO_OVERLAYS.map((none, i) => v.overlays?.[i] ?? none),
    });
  })();
  return started;
}

/** Change some settings (saved by the app, sent to every window). */
export function setVideo(change: Partial<VideoSettings>) {
  const was = useVideo.getState().settings;
  const settings = { ...was, ...change };
  // The app lets a window have the camera only while it is the source: it has
  // to know before a stage here asks for it, and says when it does.
  if (settings.source !== "camera" || was.source === "camera") useVideo.setState({ settings });
  return api.videoSet(settings);
}
