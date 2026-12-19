// What to play next, worked out in the background for the deck the music
// comes from: picks from the library and, once its track plays, similar
// tracks from the open catalogue (tempo and key heard from previews).
// Started from App.tsx (not store.ts: this module reads the store).
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { pitchSemitones, shiftedKey } from "./format";
import { shownDecks, useStore } from "./store";
import { heardBpm, leadDeck, shouldAsk } from "./suggest";
import type { Mood, OnlineTracks, Pick } from "./types";

export const WEB_KEY = "djmode.suggest.web";
export const PREVIEWS_KEY = "djmode.suggest.previews";
export const NEXT_KEY = "djmode.next.show";
const MOOD_KEY = "djmode.suggest.mood";

/** The catalogue's answer for one deck. */
export interface OnlineState {
  /** "artist|title" asked about. */
  key: string;
  bpm: number | null;
  camelot: string | null;
  seq: number;
  loading: boolean;
  /** Previews heard so far. */
  progress: { done: number; total: number } | null;
  data: OnlineTracks | null;
  error: string | null;
}

interface PicksState {
  /** The deck the music comes from. */
  lead: number | null;
  /** The lead's track (picks are for it). */
  leadPath: string | null;
  /** The best picks from the library for the lead, and how many there were. */
  local: Pick[];
  localCount: number;
  online: Record<number, OnlineState>;
  /** The track for which "Дальше" was hidden. */
  hiddenFor: string | null;
  web: boolean;
  previews: boolean;
  showNext: boolean;
}

export const usePicks = create<PicksState>()(() => ({
  lead: null,
  leadPath: null,
  local: [],
  localCount: 0,
  online: {},
  hiddenFor: null,
  web: localStorage.getItem(WEB_KEY) !== "0",
  previews: localStorage.getItem(PREVIEWS_KEY) !== "0",
  showNext: localStorage.getItem(NEXT_KEY) !== "0",
}));

/** Turn a setting on or off (kept in this window's storage). */
export function setPicksSetting(key: "web" | "previews" | "showNext", on: boolean) {
  const store = { web: WEB_KEY, previews: PREVIEWS_KEY, showNext: NEXT_KEY }[key];
  localStorage.setItem(store, on ? "1" : "0");
  usePicks.setState({ [key]: on } as Partial<PicksState>);
  if (key === "previews") {
    // Another kind of answer: ask again.
    usePicks.setState({ online: {} });
  }
  tick();
}

/** The tempo and key a deck is heard at. */
export function heardOn(deck: number): { bpm: number | null; camelot: string | null } {
  const st = useStore.getState();
  const info = st.decks[deck];
  const snap = st.status?.decks[deck];
  return {
    bpm: heardBpm(info?.bpm ?? null, snap?.tempo ?? 0),
    camelot: shiftedKey(info?.camelot, pitchSemitones(snap))?.camelot ?? info?.camelot ?? null,
  };
}

function songOf(deck: number): { artist: string; title: string; key: string } | null {
  const meta = useStore.getState().decks[deck]?.meta;
  if (!meta) return null;
  const artist = meta.artist.trim();
  const title = meta.title.trim();
  if (!artist && !title) return null;
  return { artist, title, key: `${artist}|${title}` };
}

function putOnline(deck: number, o: OnlineState | null) {
  usePicks.setState((s) => {
    const online = { ...s.online };
    if (o) online[deck] = o;
    else delete online[deck];
    return { online };
  });
}

let seq = 0;

/** Ask the catalogue about a deck's track, unless the answer in hand is
 * still good (`force`: ask anyway, as "Ещё раз"). */
function ask(deck: number, force = false) {
  const p = usePicks.getState();
  if (!p.web) return;
  const song = songOf(deck);
  if (!song) return;
  const h = heardOn(deck);
  const prev = p.online[deck] ?? null;
  const next = { key: song.key, bpm: h.bpm, camelot: h.camelot };
  if (!force && prev && (prev.loading || !prev.error) && !shouldAsk(prev, next)) return;
  if (!force && prev?.error && prev.key === song.key) return;
  const my = ++seq;
  const same = prev?.key === song.key;
  putOnline(deck, { ...next, seq: my, loading: true, progress: same ? prev.progress : null, data: same ? prev.data : null, error: null });
  api.suggestOnline(song.artist, song.title, h.bpm, h.camelot, p.previews).then(
    (data) => {
      const now = usePicks.getState().online[deck];
      if (now?.seq === my) putOnline(deck, { ...now, loading: false, progress: null, data });
    },
    (e) => {
      const now = usePicks.getState().online[deck];
      if (now?.seq === my) putOnline(deck, { ...now, loading: false, progress: null, error: String(e) });
    },
  );
}

/** Decks a view wants the catalogue's answer for (the picks panel). */
const wanted = new Set<number>();

/** A view shows this deck's online picks: ask now if needed. */
export function wantOnline(deck: number) {
  wanted.add(deck);
  ask(deck);
}

/** The view is gone. */
export function unwantOnline(deck: number) {
  wanted.delete(deck);
}

/** "Ещё раз". */
export function retryOnline(deck: number) {
  ask(deck, true);
}

// ----------------------------------------------------------------- loop --

let lastLoaded: number | null = null;
/** The lead's track and since when (online picks wait a moment). */
let leadSince = { path: "", at: 0 };
let localAsked = { sig: "", at: 0 };
let localSeq = 0;
let libraryAt = 0;
let libraryRef: unknown = null;

function tick() {
  const st = useStore.getState();
  const snap = st.status;
  const shown = shownDecks(st.fourDecks);
  const decks = st.decks.map((d, i) => ({
    loaded: !!snap?.decks[i]?.loaded || !!d.meta,
    playing: !!snap?.decks[i]?.playing,
    outGain: snap?.decks[i]?.outGain ?? 0,
  }));
  const lead = leadDeck(decks, shown, lastLoaded);
  const path = lead != null ? (st.decks[lead]?.meta?.path ?? null) : null;
  const now = Date.now();
  if (path !== leadSince.path) leadSince = { path: path ?? "", at: now };
  const p = usePicks.getState();
  if (p.lead !== lead || p.leadPath !== path) {
    usePicks.setState({ lead, leadPath: path, ...(p.leadPath !== path ? { local: [], localCount: 0 } : {}) });
  }

  // Online: the lead once it has played a moment, and what views want.
  if (lead != null && decks[lead].playing && now - leadSince.at >= 1500) ask(lead);
  for (const d of wanted) ask(d);

  // The library's picks for the lead: when its track or how it is heard
  // changes (a moment later), and now and then when the library changes.
  if (lead == null || !path) return;
  const h = heardOn(lead);
  const exclude = st.decks.map((d) => d.meta?.path).filter((x): x is string => !!x);
  const mood = (localStorage.getItem(MOOD_KEY) as Mood) || "keep";
  if (st.library !== libraryRef && now - libraryAt >= 5000) {
    libraryRef = st.library;
    libraryAt = now;
  }
  const sig = `${path}|${h.bpm}|${h.camelot}|${mood}|${exclude.join("\n")}|${libraryAt}`;
  if (sig === localAsked.sig || now - leadSince.at < 1500) return;
  localAsked = { sig, at: now };
  const my = ++localSeq;
  api.suggestTracks({ path, bpm: h.bpm, camelot: h.camelot }, exclude, mood).then(
    (r) => {
      if (my === localSeq && usePicks.getState().leadPath === path) usePicks.setState({ local: r.picks.slice(0, 5), localCount: r.picks.length });
    },
    () => undefined,
  );
}

/** Start working things out; once, when the window starts. */
export function startPicks(): () => void {
  let prevPaths = useStore.getState().decks.map((d) => d.meta?.path ?? null);
  const offStore = useStore.subscribe((s) => {
    const paths = s.decks.map((d) => d.meta?.path ?? null);
    paths.forEach((p, i) => {
      if (p && p !== prevPaths[i]) lastLoaded = i;
    });
    prevPaths = paths;
  });
  const timer = window.setInterval(tick, 1000);
  const off = listen<{ key: string; done: number; total: number }>("online-progress", (e) => {
    const { key, done, total } = e.payload;
    const online = usePicks.getState().online;
    for (const [d, o] of Object.entries(online)) {
      if (o.loading && o.key === key) putOnline(Number(d), { ...o, progress: { done, total } });
    }
  });
  return () => {
    offStore();
    window.clearInterval(timer);
    off.then((f) => f());
  };
}
