// App state. Engine status arrives ~60×/s: canvases read it straight from
// `live` every animation frame; React components get a throttled copy.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { watchDownloads } from "./downloads";
import { watchUpdates } from "./update";
import { watchNeural } from "./neural";
import type { News } from "./neuralInfo";
import { watchAnnounce } from "./announce";
import { watchRequests } from "./requests";
import { watchSchedule } from "./schedule";
import { draftEpisode, watchPodcast } from "./podcast";
import { inFolder } from "./podcastInfo";
import { colorFxDef, DEFAULT_MASTER_FX, defaultSlots, sendFx, syncFx, type FxPreset, type FxSlotUi } from "./fx";
import { fileStamp, formatBytes, formatDuration } from "./format";
import { cleanLook, RESONANCE, type Layout, type LookSettings, type Theme } from "./look";
import { headAt, trackAt, underAt } from "./scratch";
import { saveLook, takeSavedLook } from "./theme";
import type {
  AudioStatus,
  AutomixState,
  ColorFx,
  XfAssign,
  ControlShown,
  KeyBinding,
  MidiDevice,
  UserPad,
  CrossfaderCurve,
  DeckAnalyzedEvent,
  CueLabel,
  DeckGridEvent,
  DeckLabelsEvent,
  DeckLoadedEvent,
  EngineSnapshot,
  AnalyzeProgress,
  HidView,
  HistoryDay,
  KaraokeState,
  Library,
  LibraryTrack,
  ListView,
  ReadyMapping,
  RecordStatus,
  CastStatus,
  RecordStopped,
  SamplerView,
  StemsEvent,
  StemsMode,
  TimecodeDeck,
  TrackMeta,
  TrackStructure,
} from "./types";

export const DECKS = 4;
/** For DOM and SVG styles; canvases take `pal.deck`. */
export const DECK_COLORS = ["var(--deck-a)", "var(--deck-b)", "var(--deck-c)", "var(--deck-d)"];
export const DECK_NAMES = ["A", "B", "C", "D"];

/** What the sandbox puts back when it ends: the mixer as the audience heard
 * it, and where the other decks stood. */
export interface SandboxBack {
  channels: Channel[];
  crossfader: number;
  curve: CrossfaderCurve;
  mixFx: ColorFx | null;
  decks: { position: number; fxOn: boolean[]; loaded: boolean }[];
}

/** Outputs going to a hardware mixer, 0 when the decks are mixed here. */
export function externalOutputs(s: AudioStatus): number {
  return s.config.routing === "externalMixer" ? (s.stream?.channels ?? 2) : 0;
}

/** Which outputs each deck goes to on a hardware mixer, as far as there are. */
export function externalPairs(outputs: number, decks: number[]): string {
  return decks
    .filter((d) => d * 2 + 2 <= outputs)
    .map((d) => `${DECK_NAMES[d]} → ${d * 2 + 1}–${d * 2 + 2}`)
    .join(", ");
}

/** The decks on screen: A and B, or all four. */
export function shownDecks(four: boolean): number[] {
  return four ? [0, 1, 2, 3] : [0, 1];
}

const FOUR_KEY = "djmode.fourDecks";

/** Latest engine status and when it arrived, for smooth interpolation. */
export const live = {
  status: null as EngineSnapshot | null,
  receivedAt: 0,
};

/** Which of the lower two decks (C, D) play: they cannot be put away then. */
export const lowerPlaying = () => [2, 3].filter((d) => live.status?.decks[d]?.playing);

/** Seconds since the latest status, no more than it is good for. */
const since = (now: number) => Math.min((now - live.receivedAt) / 1000, 0.1);

/** Playhead (seconds), extrapolated between status updates: for pictures. A
 * scratch in place of the track moves it. */
export function livePosition(deck: number, now = performance.now()): number {
  const d = live.status?.decks[deck];
  return d ? headAt(d, since(now)) : 0;
}

/** Where the track itself is, whatever scratches over it: for times, points
 * and countdowns. */
export function trackPosition(deck: number, now = performance.now()): number {
  const d = live.status?.decks[deck];
  return d ? trackAt(d, since(now)) : 0;
}

/** Where the track runs underneath a scratch, a slip action or a loop roll, if any. */
export function liveSlipPosition(deck: number, now = performance.now()): number | null {
  const d = live.status?.decks[deck];
  return d ? underAt(d, since(now)) : null;
}

export interface DeckInfo {
  trackId: number;
  meta: TrackMeta | null;
  duration: number;
  loading: boolean;
  analyzing: boolean;
  error: string | null;
  /** The track's tempo (outside the anchors, on a floating grid). */
  bpm: number | null;
  firstBeat: number;
  /** A floating grid's anchors: [beat, seconds]; none on a constant grid. */
  anchors: [number, number][];
  /** The grid was set by hand. */
  gridEdited: boolean;
  /** Names and colours of the hot cues, by pad. */
  hotLabels: CueLabel[];
  key: string | null;
  camelot: string | null;
  waveform: Uint8Array | null;
  waveformRate: number;
  /** Bars, phrases and parts (seconds), once analysed. */
  structure: TrackStructure | null;
}

const emptyDeck = (): DeckInfo => ({
  trackId: 0,
  meta: null,
  duration: 0,
  loading: false,
  analyzing: false,
  error: null,
  bpm: null,
  firstBeat: 0,
  anchors: [],
  gridEdited: false,
  hotLabels: [],
  key: null,
  camelot: null,
  waveform: null,
  waveformRate: 150,
  structure: null,
});

export interface Channel {
  volume: number;
  gainDb: number;
  eq: [number, number, number];
  filter: number;
  /** What the filter knob does. */
  colorFx: ColorFx;
  /** Of the filter, 0 … 1. */
  resonance: number;
  /** Crossfader side. */
  xf: XfAssign;
}

export type PadPage = "cues" | "cueloop" | "keycue" | "roll" | "loop" | "saved" | "jump" | "slicer" | "sampler" | "scratch" | "scratch_bank" | "user";

export interface SamplerUi {
  volume: number;
  pfl: boolean;
  /** Beats a recording takes (from a deck with no loop on, the master or
   *  the microphone). */
  recBeats: number;
  /** The next pad pressed records from here. */
  arm: "master" | "mic" | null;
}

export interface DeckUi {
  pitchRange: number;
  loopBeats: number;
  jumpBeats: number;
  vinyl: boolean;
  padPage: PadPage;
  /** The second row of pads, in the layout «Выступление». */
  padPage2: PadPage;
  /** Slicer step, in beats. */
  sliceBeats: number;
  /** Cue loop length, in beats. */
  cueLoopBeats: number;
  /** Hot cue the Keycue pads play, and the key shift of its first pad. */
  keycueCue: number;
  keycueBase: number;
  /** Beat grid editor open in place of the pads. */
  gridEdit: boolean;
  /** Effect and params in each FX slot (on/off comes from the engine). */
  fx: FxSlotUi[];
}

/** "pos": the order of a playlist or of the history. */
export type SortKey = "title" | "artist" | "bpm" | "key" | "duration" | "genre" | "added" | "pos";

/** What the browser lists. */
export type Source =
  | { kind: "all" }
  | { kind: "folder"; path: string }
  | { kind: "list"; id: number }
  | { kind: "history"; day: string }
  /** A built-in smart folder (filters.ts SMART id, "genre:…", "decade:…"). */
  | { kind: "smart"; id: string }
  /** A smart folder the DJ made (a list of kind "filter"). */
  | { kind: "filter"; id: number }
  /** The karaoke singers' queue. */
  | { kind: "karaoke" }
  /** What the guests ask for from their phones. */
  | { kind: "requests" }
  /** Tracks to mix into from a deck's track. */
  | { kind: "suggest"; deck: number };

/** Quick filters above the track list. */
export interface QuickFilters {
  /** BPM within 4% of the deck being mixed into. */
  bpm: boolean;
  /** Key compatible with it. */
  key: boolean;
  /** Not heard in this session. */
  fresh: boolean;
}

/** A file of a playlist or of the history, in order. */
export interface SourceItem {
  path: string;
  /** For the history: when it came in (Unix seconds). */
  played?: number;
}

export interface DragState {
  track: LibraryTrack;
  /** All tracks being dragged (the selection), in list order. */
  paths: string[];
  x: number;
  y: number;
}

export interface ToastAction {
  label: string;
  run(): void;
}

interface State {
  status: EngineSnapshot | null;
  decks: DeckInfo[];
  channels: Channel[];
  deckUi: DeckUi[];
  masterFx: FxSlotUi[];
  masterFxOpen: boolean;
  /** Effect on the deck the crossfader moves away from. */
  mixFx: ColorFx | null;
  setMixFx(kind: ColorFx | null): void;
  fxPresets: FxPreset[];
  saveFxPresets(presets: FxPreset[]): void;
  crossfader: number;
  curve: CrossfaderCurve;
  masterVolume: number;
  phonesVolume: number;
  phonesMix: number;
  waveZoom: number;

  /** Theme, layout, library font and clock (theme.ts puts them on the page). */
  look: LookSettings;
  /** The user's own themes. */
  themes: Theme[];
  /** The theme editor is open on this one (id "": a new one). */
  themeEdit: Theme | null;
  setLayout(l: Layout): void;

  library: Library;
  scanning: string | null;
  search: string;
  source: Source;
  /** The files of a playlist / history day, in order (null for folders). */
  sourceItems: SourceItem[] | null;
  openSource(src: Source): void;
  refreshSource(): void;
  lists: ListView[];
  historyDays: HistoryDay[];
  quick: QuickFilters;
  /** The tag, point or lyrics editor, when open. */
  editing:
    | { kind: "tags"; paths: string[] }
    | { kind: "poi"; path: string }
    | { kind: "lyrics"; path: string }
    | { kind: "clean"; path: string }
    | { kind: "video"; path: string }
    | { kind: "transition"; from: string; to: string }
    | null;
  automix: AutomixState | null;
  karaoke: KaraokeState | null;
  sort: { key: SortKey; desc: boolean };
  /** The row the keyboard moves from (the last one clicked). */
  selected: string | null;
  /** All selected rows (several with Shift / Cmd-click). */
  selection: string[];
  drag: DragState | null;
  analyze: AnalyzeProgress | null;

  settingsOpen: boolean;
  helpOpen: boolean;
  midiOpen: boolean;
  /** The "track by link" card: the link (none: typed in the card) and the
   * deck it was pasted over. */
  linkCard: { url: string | null; deck: number | null } | null;
  /** Decks go out separately to a hardware mixer: the card's outputs, 0 when not. */
  externalMixer: number;
  midiDevices: MidiDevice[];
  /** Mappings of known controllers, and the HID devices (null: not asked yet). */
  readyMappings: ReadyMapping[];
  hid: HidView | null;
  /** What is on the turntables, as the settings have it. */
  timecodeDecks: TimecodeDeck[];
  toast: string | null;
  /** A button in the toast. */
  toastAction: ToastAction | null;

  /** Keys and the "own" pads, as the backend runs them. */
  keys: KeyBinding[];
  userPads: UserPad[];
  /** Light of each "own" pad per deck (null: the action has no light). */
  padLights: (boolean | null)[][];

  record: RecordStatus;
  /** The live stream. */
  cast: CastStatus;
  stemsMode: StemsMode;
  /** Per deck: the latest word on splitting its track. */
  stems: (StemsEvent | null)[];
  /** Recording starts by itself when music starts. */
  recordAutoStart: boolean;

  sampler: SamplerView | null;
  samplerUi: SamplerUi;
  setSamplerUi(patch: Partial<SamplerUi>): void;

  setChannel(deck: number, patch: Partial<Channel>): void;
  /** Two decks on screen or four. */
  fourDecks: boolean;
  setFourDecks(on: boolean): void;
  /** The sandbox is on: what to put back when it ends. */
  sandbox: SandboxBack | null;
  sandboxStart(): Promise<void>;
  sandboxEnd(): Promise<void>;
  setDeckUi(deck: number, patch: Partial<DeckUi>): void;
  setCrossfader(x: number): void;
  setCurve(c: CrossfaderCurve): void;
  setMasterVolume(v: number): void;
  setPhones(volume: number, mix: number): void;
  loadTrack(deck: number, path: string): void;
  notify(msg: string, action?: ToastAction): void;
}

export const useStore = create<State>()((set, get) => ({
  status: null,
  decks: Array.from({ length: DECKS }, emptyDeck),
  channels: Array.from({ length: DECKS }, (_, i) => ({ volume: 1, gainDb: 0, eq: [0, 0, 0], filter: 0, colorFx: "filter" as ColorFx, resonance: RESONANCE, xf: (i % 2 === 0 ? "left" : "right") as XfAssign })),
  fourDecks: localStorage.getItem(FOUR_KEY) === "1",
  sandbox: null,
  async sandboxStart() {
    const st = get();
    if (st.sandbox) return;
    const snap = live.status;
    // The engine refuses a turned Color FX too; say which.
    const d = snap?.decks.findIndex((x) => x?.playing) ?? -1;
    const ch = d >= 0 ? st.channels[d] : null;
    if (ch && Math.abs(ch.filter) >= 0.02 && ch.colorFx !== "filter") {
      st.notify(`На деке ${DECK_NAMES[d]} повёрнута ручка ${colorFxDef(ch.colorFx).label} — верните её в центр`);
      return;
    }
    const back: SandboxBack = {
      channels: st.channels.map((c) => ({ ...c, eq: [...c.eq] as [number, number, number] })),
      crossfader: st.crossfader,
      curve: st.curve,
      mixFx: st.mixFx,
      decks: (snap?.decks ?? []).map((x) => ({ position: x?.position ?? 0, fxOn: [...(x?.fxOn ?? [])], loaded: !!x?.loaded })),
    };
    try {
      await api.sandboxSet(true);
      set({ sandbox: back });
    } catch (e) {
      st.notify(String(e));
    }
  },
  async sandboxEnd() {
    const st = get();
    const back = st.sandbox;
    if (!back) return api.sandboxSet(false).catch(() => undefined);
    const heard = live.status?.sandbox?.deck ?? -1;
    // The mixer as the audience heard it, then the decks: the one it heard
    // carries on, the others go back to where they were, stopped.
    back.channels.forEach((c, i) => st.setChannel(i, c));
    st.setCrossfader(back.crossfader);
    st.setCurve(back.curve);
    st.setMixFx(back.mixFx);
    const now = live.status;
    now?.masterFxOn.forEach((on, slot) => on && sendFx("master", { type: "setFxOn", value: { slot, on: false } }));
    now?.decks.forEach((x, i) => {
      if (!x) return;
      x.fxOn.forEach((on, slot) => {
        const want = i !== heard && (back.decks[i]?.fxOn[slot] ?? false);
        if (on !== want) sendFx(i, { type: "setFxOn", value: { slot, on: want } });
      });
      if (i === heard || !x.loaded) return;
      if (x.playing) api.deck(i, { type: "pause" });
      if (x.loop?.active) api.deck(i, { type: "loopExit" });
      if (back.decks[i]?.loaded) api.deck(i, { type: "seek", value: back.decks[i].position });
    });
    set({ sandbox: null });
    await api.sandboxSet(false).catch((e) => st.notify(String(e)));
  },
  masterFx: defaultSlots(DEFAULT_MASTER_FX),
  masterFxOpen: false,
  fxPresets: [],
  saveFxPresets(presets) {
    set({ fxPresets: presets });
    api.setFxPresets(presets).then(
      (saved) => set({ fxPresets: saved }),
      (e) => get().notify(String(e)),
    );
  },
  mixFx: null,
  setMixFx(kind) {
    set({ mixFx: kind });
    api.mixer({ type: "mixFx", value: kind });
  },
  deckUi: Array.from({ length: DECKS }, () => ({ pitchRange: 0.08, loopBeats: 4, jumpBeats: 4, vinyl: true, padPage: "cues" as PadPage, padPage2: "roll" as PadPage, sliceBeats: 1, cueLoopBeats: 4, keycueCue: 0, keycueBase: -3, gridEdit: false, fx: defaultSlots() })),
  crossfader: 0,
  curve: "full",
  masterVolume: 0.8,
  phonesVolume: 0.8,
  phonesMix: 0,
  waveZoom: 8,

  // The backend leaves it for the page, so nothing jumps after the start.
  look: cleanLook((globalThis as { __DJ_LOOK__?: unknown }).__DJ_LOOK__),
  themes: [],
  themeEdit: null,
  setLayout(layout) {
    if (layout === "simple" && get().fourDecks) {
      get().setFourDecks(false);
      // Refused, with a toast of its own: a deck of the lower two plays.
      if (get().fourDecks) return;
    }
    saveLook({ layout });
  },

  library: { folders: [], tracks: [] },
  scanning: null,
  search: "",
  source: { kind: "all" },
  sourceItems: null,
  openSource(src) {
    const ordered = src.kind !== "all" && src.kind !== "folder";
    const sort = get().sort;
    set({
      source: src,
      sourceItems: src.kind === "list" || src.kind === "history" ? [] : null,
      sort: ordered ? { key: "pos", desc: false } : sort.key === "pos" ? { key: "artist", desc: false } : sort,
      selection: [],
    });
    get().refreshSource();
  },
  refreshSource() {
    const src = get().source;
    const done = (items: SourceItem[]) => {
      if (get().source === src) set({ sourceItems: items });
    };
    const fail = (e: unknown) => get().notify(String(e));
    if (src.kind === "list") api.listPaths(src.id).then((ps) => done(ps.map((path) => ({ path }))), fail);
    else if (src.kind === "history") api.historyDay(src.day).then((ps) => done(ps), fail);
  },
  lists: [],
  historyDays: [],
  quick: { bpm: false, key: false, fresh: false },
  editing: null,
  automix: null,
  karaoke: null,
  sort: { key: "artist", desc: false },
  selected: null,
  selection: [],
  analyze: null,
  drag: null,

  settingsOpen: false,
  helpOpen: false,
  midiOpen: false,
  linkCard: null,
  externalMixer: 0,
  midiDevices: [],
  readyMappings: [],
  hid: null,
  timecodeDecks: [],
  keys: [],
  userPads: [],
  padLights: Array.from({ length: DECKS }, () => Array(8).fill(null)),
  toast: null,
  toastAction: null,

  record: { recording: false, waiting: false, secs: 0, bytes: 0, file: "", folder: "", dropped: 0, tracks: 0 },
  cast: { live: false, state: "off", error: null, secs: 0, bytes: 0, listeners: 0, title: "", links: [], target: "direct" },
  stemsMode: "load",
  stems: Array.from({ length: DECKS }, () => null),
  recordAutoStart: false,

  sampler: null,
  samplerUi: { volume: 0.8, pfl: false, recBeats: 4, arm: null },
  setSamplerUi(patch) {
    const next = { ...get().samplerUi, ...patch };
    set({ samplerUi: next });
    if (patch.volume !== undefined) api.sampler({ type: "volume", value: next.volume });
    if (patch.pfl !== undefined) api.sampler({ type: "pfl", value: next.pfl });
  },

  setChannel(deck, patch) {
    const prev = get().channels[deck];
    const next = { ...prev, ...patch };
    set({ channels: get().channels.map((c, i) => (i === deck ? next : c)) });
    if (patch.volume !== undefined) api.deck(deck, { type: "setVolume", value: next.volume });
    if (patch.gainDb !== undefined) api.deck(deck, { type: "setGainDb", value: next.gainDb });
    if (patch.filter !== undefined) api.deck(deck, { type: "setFilter", value: next.filter });
    if (patch.colorFx !== undefined) api.deck(deck, { type: "setColorFx", value: next.colorFx });
    if (patch.resonance !== undefined) api.deck(deck, { type: "setFilterResonance", value: next.resonance });
    if (patch.xf !== undefined) api.deck(deck, { type: "setXfAssign", value: next.xf });
    if (patch.eq) {
      next.eq.forEach((v, band) => {
        if (v !== prev.eq[band]) api.deck(deck, { type: "setEq", value: { band, value: v } });
      });
    }
  },
  setFourDecks(on) {
    // A hidden deck would play on with nothing to stop it.
    const playing = on ? [] : lowerPlaying();
    if (playing.length) {
      get().notify(`Дека ${playing.map((d) => DECK_NAMES[d]).join(" и ")} играет — остановите, чтобы оставить две деки`);
      return;
    }
    localStorage.setItem(FOUR_KEY, on ? "1" : "0");
    set({ fourDecks: on });
    api.remoteDecks(on ? 4 : 2);
  },
  setDeckUi(deck, patch) {
    set({ deckUi: get().deckUi.map((d, i) => (i === deck ? { ...d, ...patch } : d)) });
    if (patch.pitchRange !== undefined || patch.vinyl !== undefined || patch.loopBeats !== undefined || patch.jumpBeats !== undefined) {
      pushDeckUi(deck);
    }
  },
  setCrossfader(x) {
    const v = Math.max(-1, Math.min(1, x));
    set({ crossfader: v });
    api.mixer({ type: "crossfader", value: v });
  },
  setCurve(c) {
    set({ curve: c });
    api.mixer({ type: "crossfaderCurve", value: c });
  },
  setMasterVolume(v) {
    set({ masterVolume: v });
    api.mixer({ type: "masterVolume", value: v });
  },
  setPhones(volume, mix) {
    set({ phonesVolume: volume, phonesMix: mix });
    api.mixer({ type: "headphoneVolume", value: volume });
    api.mixer({ type: "headphoneMix", value: mix });
  },
  loadTrack(deck, path) {
    const d = live.status?.decks[deck];
    if (d?.playing) {
      get().notify(`Дека ${DECK_NAMES[deck]} играет — сначала поставьте её на паузу`);
      return;
    }
    api.load(deck, path).catch((e) => get().notify(String(e)));
  },
  notify(msg, action) {
    set({ toast: msg, toastAction: action ?? null });
    window.clearTimeout(toastTimer);
    // (With a button it stays until there was time to press it.)
    toastTimer = window.setTimeout(() => set({ toast: null, toastAction: null }), action ? 10000 : 3500);
  },
}));

let toastTimer = 0;

/** News of the optional model; what is done about it in the settings is one
 * press away. */
export function notifyNeural({ text, settings }: News) {
  const { settingsOpen, notify } = useStore.getState();
  notify(text, settings && !settingsOpen ? { label: "Настройки", run: () => useStore.setState({ settingsOpen: true }) } : undefined);
}

function patchDeck(deck: number, patch: Partial<DeckInfo>) {
  const s = useStore.getState();
  useStore.setState({ decks: s.decks.map((d, i) => (i === deck ? { ...d, ...patch } : d)) });
}

let started = false;

/** Tell the backend what scripts need from a deck's settings. */
function pushDeckUi(deck: number) {
  const { pitchRange, vinyl, loopBeats, jumpBeats } = useStore.getState().deckUi[deck];
  api.controlUiState(deck, { pitchRange, vinyl, loopBeats, jumpBeats }).catch(console.warn);
}

/** Show values a key, pad or controller changed, without sending them back. */
function showControlled(list: ControlShown[]) {
  const s = useStore.getState();
  let { channels, deckUi } = s;
  const top: Partial<State> = {};
  for (const v of list) {
    const d = v.deck ?? 0;
    switch (v.key) {
      case "volume":
      case "gainDb":
      case "filter":
        channels = channels.map((c, i) => (i === d ? { ...c, [v.key]: v.value } : c));
        break;
      case "eq":
        channels = channels.map((c, i) => (i === d ? { ...c, eq: c.eq.map((e, b) => (b === v.band ? v.value : e)) as [number, number, number] } : c));
        break;
      case "loopBeats":
      case "jumpBeats":
        deckUi = deckUi.map((u, i) => (i === d ? { ...u, [v.key]: v.value } : u));
        break;
      case "vinyl":
        deckUi = deckUi.map((u, i) => (i === d ? { ...u, vinyl: v.value !== 0 } : u));
        break;
      case "crossfader":
        top.crossfader = v.value;
        break;
      case "masterVolume":
        top.masterVolume = v.value;
        break;
      case "phonesVolume":
        top.phonesVolume = v.value;
        break;
      case "phonesMix":
        top.phonesMix = v.value;
        break;
    }
  }
  useStore.setState({ ...top, channels, deckUi });
}

/** Known controllers and HID devices, asked again after a change. */
export const refreshReady = () => api.controllersReady().then((readyMappings) => useStore.setState({ readyMappings: readyMappings ?? [] }), console.warn);
export const refreshHid = () => api.hidGet().then((hid) => useStore.setState({ hid }), console.warn);

/** Subscribe to backend events and push initial mixer state. Call once. */
export async function startBridge() {
  if (started) return;
  started = true;
  useStore.getState().deckUi.forEach((ui, deck) => syncFx(deck, ui.fx));
  syncFx("master", useStore.getState().masterFx);
  api.fxPresets().then((fxPresets) => useStore.setState({ fxPresets }), console.warn);
  const { look } = useStore.getState();
  api.lookGet().then((v) => {
    useStore.setState({ themes: v.themes });
    // Unless it was changed while the answer was on its way.
    if (useStore.getState().look === look) takeSavedLook(v.look);
  }, console.warn);

  let frame = 0;
  // Autostart: when music starts (not while it already plays, so stopping
  // a recording by hand sticks).
  let wasPlaying = true;
  let starting = false;
  api.recordSettings().then((v) => useStore.setState({ recordAutoStart: v.settings.autoStart }), console.warn);
  await listen<EngineSnapshot>("engine-status", (e) => {
    live.status = e.payload;
    live.receivedAt = performance.now();
    const playing = e.payload.decks.some((d) => d.playing && d.outGain > 0.05);
    const st = useStore.getState();
    if (playing && !wasPlaying && st.recordAutoStart && !st.record.recording && !starting) {
      starting = true;
      api
        .recordStart(fileStamp())
        .then(
          () => st.notify("Запись началась сама — заиграла музыка"),
          (err) => st.notify(String(err)),
        )
        .finally(() => (starting = false));
    }
    wasPlaying = playing;
    // React gets every other update (~30/s): enough for lights and labels.
    if (frame++ % 2 === 0) useStore.setState({ status: e.payload });
  });

  await listen<{ deck: number; meta: TrackMeta }>("deck-loading", (e) => {
    patchDeck(e.payload.deck, { ...emptyDeck(), meta: e.payload.meta, loading: true });
  });

  await listen<DeckLoadedEvent>("deck-loaded", (e) => {
    const { deck, trackId, meta, duration, hotLabels } = e.payload;
    patchDeck(deck, {
      trackId,
      meta,
      duration,
      hotLabels: hotLabels ?? [],
      loading: false,
      analyzing: true,
      error: null,
      bpm: meta.bpm,
      anchors: [],
      structure: null,
    });
  });

  await listen<DeckAnalyzedEvent>("deck-analyzed", async (e) => {
    const p = e.payload;
    let waveform: Uint8Array | null = null;
    try {
      waveform = await api.waveform(p.deck, p.trackId);
    } catch {
      /* superseded by another load */
    }
    if (useStore.getState().decks[p.deck].trackId !== p.trackId) return;
    patchDeck(p.deck, {
      analyzing: false,
      bpm: p.bpm,
      firstBeat: p.firstBeat ?? 0,
      anchors: p.anchors,
      gridEdited: p.gridEdited,
      key: p.key,
      camelot: p.camelot,
      waveform,
      waveformRate: p.waveformRate,
      structure: p.structure ?? null,
    });
  });

  await listen<DeckLabelsEvent>("deck-labels", (e) => {
    const p = e.payload;
    if (useStore.getState().decks[p.deck].trackId !== p.trackId) return;
    patchDeck(p.deck, { hotLabels: p.labels });
  });

  await listen<DeckGridEvent>("deck-grid", (e) => {
    const p = e.payload;
    if (useStore.getState().decks[p.deck].trackId !== p.trackId) return;
    patchDeck(p.deck, { bpm: p.bpm, firstBeat: p.firstBeat ?? 0, anchors: p.anchors, gridEdited: p.gridEdited, structure: p.structure ?? null });
  });

  await listen<RecordStatus>("record-status", (e) => useStore.setState({ record: e.payload }));
  api.remoteDecks(useStore.getState().fourDecks ? 4 : 2);
  await listen<StemsEvent>("deck-stems", (e) => {
    useStore.setState({ stems: useStore.getState().stems.map((x, i) => (i === e.payload.deck ? e.payload : x)) });
  });
  api.stemsGet().then((info) => useStore.setState({ stemsMode: info.mode }), console.warn);
  await listen<{ device: string; ip: string; joined: boolean }>("remote-phone", (e) => {
    const p = e.payload;
    useStore.getState().notify(`${p.joined ? "Подключился пульт" : "Отключился пульт"}: ${p.device} (${p.ip})`);
  });
  await listen<CastStatus>("cast-status", (e) => {
    const was = useStore.getState().cast;
    useStore.setState({ cast: e.payload });
    // The stream ended by itself (a refusal, a fault): say why.
    if (was.live && !e.payload.live && e.payload.error) useStore.getState().notify(e.payload.error);
  });
  await listen<RecordStopped>("record-stopped", (e) => {
    const r = e.payload;
    const notify = useStore.getState().notify;
    if (r.error) notify(r.error);
    else if (r.secs === 0) notify("Запись остановлена: звука так и не было, файл не сохранён");
    else {
      // (Of a recording in several files none is the whole mix.)
      const podcast = r.parts === 1 ? { label: "В подкаст", run: () => void draftEpisode(inFolder(r.folder, r.file)) } : undefined;
      notify(`Запись сохранена: ${r.file} — ${formatDuration(r.secs)}, ${formatBytes(r.bytes)}${r.tracks ? `, треков: ${r.tracks}` : ""}`, podcast);
    }
  });

  await listen<SamplerView>("sampler-changed", (e) => useStore.setState({ sampler: e.payload }));
  await listen<string>("sampler-error", (e) => useStore.getState().notify(e.payload));
  api.samplerGet().then((v) => useStore.setState({ sampler: v }), console.warn);

  await listen<{ deck: number; path: string; message: string }>("deck-error", (e) => {
    patchDeck(e.payload.deck, { loading: false, analyzing: false, error: e.payload.message });
    useStore.getState().notify(`Не удалось открыть файл: ${e.payload.message}`);
  });

  // Batch analysis sends many updates: apply them a few times a second.
  const updates = new Map<string, LibraryTrack>();
  let flush = 0;
  await listen<LibraryTrack>("library-track-updated", (e) => {
    updates.set(e.payload.path, e.payload);
    if (flush) return;
    flush = window.setTimeout(() => {
      flush = 0;
      const s = useStore.getState();
      const tracks = s.library.tracks.map((x) => updates.get(x.path) ?? x);
      // A deck holding an edited track shows the new tags and key.
      const decks = s.decks.map((d) => {
        const t = d.meta && updates.get(d.meta.path);
        if (!t || !d.meta) return d;
        const meta = { ...d.meta, title: t.title, artist: t.artist, album: t.album, genre: t.genre, year: t.year };
        return { ...d, meta, key: t.key ?? d.key, camelot: t.camelot ?? d.camelot };
      });
      updates.clear();
      useStore.setState({ library: { ...s.library, tracks }, decks });
    }, 250);
  });

  await listen<AnalyzeProgress>("library-analyze", (e) => {
    useStore.setState({ analyze: e.payload });
    if (!e.payload.running && e.payload.failed) {
      useStore.getState().notify(`Не удалось проанализировать: ${e.payload.failed}`);
    }
  });

  await listen<{ folder: string; found: number; done: boolean }>("library-scan", (e) => {
    useStore.setState({ scanning: e.payload.done ? null : e.payload.folder });
  });

  await listen("library-changed", async () => {
    useStore.setState({ library: await api.library() });
  });

  await watchDownloads((msg) => useStore.getState().notify(msg));
  await watchUpdates();
  await watchNeural(notifyNeural, () => useStore.getState().stemsMode === "off");
  await watchSchedule((msg) => useStore.getState().notify(msg));
  await watchAnnounce((msg, action) => useStore.getState().notify(msg, action));
  await watchRequests((msg) => useStore.getState().notify(msg));
  await watchPodcast((msg) => useStore.getState().notify(msg));

  await listen<ListView[]>("lists-changed", (e) => {
    const s = useStore.getState();
    useStore.setState({ lists: e.payload });
    if ((s.source.kind === "list" || s.source.kind === "filter") && !e.payload.some((l) => l.id === (s.source as { id: number }).id)) {
      s.openSource({ kind: "all" });
    }
  });
  await listen<number>("list-items-changed", (e) => {
    const s = useStore.getState();
    if (s.source.kind === "list" && s.source.id === e.payload) s.refreshSource();
  });
  await listen<AutomixState>("automix", (e) => useStore.setState({ automix: e.payload }));
  await listen<ControlShown[]>("control-mixer", (e) => showControlled(e.payload));
  // An action from a key, a pad or a controller did not work out: why.
  await listen<string>("control-note", (e) => useStore.getState().notify(e.payload));
  await listen<MidiDevice[]>("midi-devices", (e) => useStore.setState({ midiDevices: e.payload }));
  await listen("controllers-changed", () => void refreshReady());
  await listen<HidView>("hid-devices", (e) => useStore.setState({ hid: e.payload }));
  await listen<(boolean | null)[][]>("control-pad-lights", (e) => useStore.setState({ padLights: e.payload }));
  // Automix moves the crossfader and the bass: show it without sending it back.
  await listen<{ crossfader: number | null; bass: [number, number] | null }>("automix-mixer", (e) => {
    const s = useStore.getState();
    const { crossfader, bass } = e.payload;
    if (crossfader != null) useStore.setState({ crossfader });
    if (bass) {
      const [deck, v] = bass;
      useStore.setState({
        channels: s.channels.map((c, i) => (i === deck ? { ...c, eq: [v, c.eq[1], c.eq[2]] as [number, number, number] } : c)),
      });
    }
  });
  await listen<string>("automix-skipped", (e) => useStore.getState().notify(`Automix пропустил: ${e.payload}`));
  await listen<KaraokeState>("karaoke", (e) => useStore.setState({ karaoke: e.payload }));
  await listen<string>("karaoke-problem", (e) => useStore.getState().notify(`Караоке: ${e.payload}`));
  await listen("history-changed", async () => {
    useStore.setState({ historyDays: await api.historyDays() });
    const s = useStore.getState();
    if (s.source.kind === "history") s.refreshSource();
  });

  useStore.setState({ library: await api.library() });
  api.lists().then((lists) => useStore.setState({ lists }), console.warn);
  api.historyDays().then((historyDays) => useStore.setState({ historyDays }), console.warn);
  api.automixGet().then((automix) => useStore.setState({ automix }), console.warn);
  api.karaokeGet().then((karaoke) => useStore.setState({ karaoke }), console.warn);
  api.midiDevices().then((midiDevices) => useStore.setState({ midiDevices }), console.warn);
  refreshReady();
  refreshHid();
  api.timecodeStatus().then((v) => useStore.setState({ timecodeDecks: v?.config.decks ?? [] }), console.warn);
  api.controlsGet().then((c) => useStore.setState({ keys: c.keys, userPads: c.pads, padLights: c.lights }), console.warn);
  api
    .audioStatus()
    .then((s) => useStore.setState({ externalMixer: externalOutputs(s) }))
    .catch(console.warn);

  // The engine starts with its own defaults: send ours.
  const s = useStore.getState();
  s.setCrossfader(s.crossfader);
  s.setCurve(s.curve);
  s.setMasterVolume(s.masterVolume);
  s.setPhones(s.phonesVolume, s.phonesMix);
  s.channels.forEach((c, i) => s.setChannel(i, { ...c }));
  s.setMixFx(s.mixFx);
  for (let d = 0; d < DECKS; d++) pushDeckUi(d);
}
